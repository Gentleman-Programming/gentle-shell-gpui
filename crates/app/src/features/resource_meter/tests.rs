//! What the tests of the meter share: a computer told by the test instead of
//! this one, and what the meter knows. Those that need a window are in
//! `workspace/resource_meter.rs`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gentle_core::diagnostics::Process;
use gentle_core::resource_meter::{Fit, Level, Reading, Setting};
use gpui_kit::{App, TestAppContext};

use super::sampler::Computer;
use super::{Shared, bar, get, load};
use crate::shared::ui;

pub(crate) const MB: u64 = 1 << 20;
pub(crate) const GB: u64 = 1 << 30;
/// The app's process, in a computer a test tells.
const APP: u32 = 10;

/// A computer of 10 cores and 16 GB with the processes the test says.
#[derive(Clone, Default)]
pub(crate) struct Told(Arc<Mutex<(Vec<Process>, usize)>>);

impl Told {
    pub fn say(&self, table: Vec<Process>) {
        self.0.lock().unwrap().0 = table;
    }

    /// How many times it was measured.
    pub fn reads(&self) -> usize {
        self.0.lock().unwrap().1
    }

    pub(super) fn read(&self) -> (u32, Option<u32>, Vec<Process>, Computer) {
        let mut told = self.0.lock().unwrap();
        told.1 += 1;
        let computer = Computer {
            cores: 10,
            memory: 16 * GB,
        };
        (APP, None, told.0.clone(), computer)
    }
}

/// The app alone, taking `share` of the whole CPU and `memory`.
pub(crate) fn app_alone(share: f32, memory: u64) -> Vec<Process> {
    vec![Process {
        pid: APP,
        parent: Some(1),
        name: String::new(),
        cpu: share * 10.,
        rss: memory,
        started: 100,
    }]
}

/// The meter as a launch leaves it with the setting at `store`, measuring
/// what `told` says.
pub(crate) fn watch(store: Option<PathBuf>, told: &Told, cx: &mut App) {
    load(store, cx);
    let meter = cx.global::<Shared>().0.clone();
    meter.update(cx, |meter, _| meter.told = Some(told.clone()));
}

/// Runs `each` whenever the meter asks to be drawn again.
pub(crate) fn notified(mut each: impl FnMut() + 'static, cx: &mut App) -> gpui_kit::Subscription {
    let meter = get(cx).unwrap();
    cx.observe(&meter, move |_, _| each())
}

/// Whether it measures now.
pub(crate) fn measuring(cx: &App) -> bool {
    get(cx).is_some_and(|meter| meter.read(cx).sampling.is_some())
}

pub(crate) fn drawn(cx: &App) -> Fit {
    get(cx).map_or(Fit::Hidden, |meter| meter.read(cx).room.drawn())
}

/// What the bar says, in words.
pub(crate) fn says(cx: &App) -> String {
    let meter = get(cx).unwrap();
    bar::Figures::new(meter.read(cx), cx).says
}

pub(crate) fn on() -> Setting {
    Setting::default().turned(true)
}

/// `says` as the bar of this system says it.
pub(crate) fn on_this_system(says: &str, cx: &App) -> String {
    bar::with_shared(says.into(), super::sampler::RESIDENT, cx)
}

/// Windows and Linux count what processes share in each, more than their own
/// windows tell; macOS doesn't.
#[gpui_kit::test]
fn the_memory_says_what_it_includes(cx: &mut TestAppContext) {
    cx.update(|cx| {
        load(None, cx);
        let says = |resident, cx: &App| bar::with_shared("9 GB".into(), resident, cx);
        for (language, shared) in [
            ("es", "9 GB (la compartida cuenta en cada proceso)"),
            ("en", "9 GB (shared memory counts in each process)"),
        ] {
            crate::shared::language::use_for_test(language, cx);
            assert_eq!(says(true, cx), shared);
            assert_eq!(says(false, cx), "9 GB");
        }
    });
}

/// Orange over half of the computer and red over three quarters, each figure
/// by itself, and always in words too.
#[gpui_kit::test]
fn each_figure_has_the_color_of_its_own_level(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert_eq!(bar::tone(Level::Normal), None);
        assert_eq!(bar::tone(Level::High), Some(ui::warning()));
        assert_eq!(bar::tone(Level::Critical), Some(ui::danger()));

        load(None, cx);
        crate::shared::language::use_for_test("es", cx);
        super::set(on(), cx);
        let meter = get(cx).unwrap();
        meter.update(cx, |meter, cx| {
            let sample = |cpu, memory| super::sampler::Sample {
                reading: Reading { cpu, memory },
                cpu_known: true,
                computer: Computer {
                    cores: 10,
                    memory: 16 * GB,
                },
            };
            meter.measured(sample(9.2, 26 * GB / 10), cx);
            let figures = bar::Figures::new(meter, cx);
            let says = "Gentle Shell usa el 9\u{a0}% de la CPU y 2,6\u{a0}GB de memoria";
            assert_eq!(figures.says, on_this_system(says, cx));
            let levels =
                |figures: bar::Figures| (figures.cpu.unwrap().level, figures.memory.unwrap().level);
            assert_eq!(levels(figures), (Level::Normal, Level::Normal));
            meter.measured(sample(78., 9 * GB), cx);
            let figures = bar::Figures::new(meter, cx);
            assert!(figures.says.contains("78\u{a0}%"), "{}", figures.says);
            assert_eq!(levels(figures), (Level::Critical, Level::High));
        });
    });
}
