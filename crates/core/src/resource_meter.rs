//! The CPU and memory meter: which processes are Gentle Shell's, the figures
//! and how they are written, their color, and how much of the meter the title
//! bar has room for. The app measures (`features/resource_meter`); nothing
//! here reads the system.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use crate::diagnostics::Process;

/// The `resourceMeter` key of the app's `settings.json`:
/// `{ "show": true, "cpu": true, "memory": true }`. Without it the meter is
/// off.
pub const KEY: &str = "resourceMeter";

/// What the title bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    pub show: bool,
    pub cpu: bool,
    pub memory: bool,
}

impl Default for Setting {
    fn default() -> Self {
        Self {
            show: false,
            cpu: true,
            memory: true,
        }
    }
}

/// One of the two figures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Figure {
    Cpu,
    Memory,
}

impl Setting {
    /// The saved value; what is missing or unreadable is the default, off.
    pub fn from_json(value: Option<&Value>) -> Self {
        let default = Self::default();
        let read = |name: &str, default| {
            value
                .and_then(|value| value[name].as_bool())
                .unwrap_or(default)
        };
        Self {
            show: read("show", default.show),
            cpu: read("cpu", default.cpu),
            memory: read("memory", default.memory),
        }
    }

    pub fn to_json(self) -> Value {
        json!({ "show": self.show, "cpu": self.cpu, "memory": self.memory })
    }

    /// Whether the bar has a figure to show, so it is measured.
    pub fn measures(self) -> bool {
        self.show && (self.cpu || self.memory)
    }

    /// Turned on or off whole: on without a figure chosen is both.
    pub fn turned(self, show: bool) -> Self {
        let neither = !self.cpu && !self.memory;
        Self {
            show,
            cpu: self.cpu || neither,
            memory: self.memory || neither,
        }
    }

    /// With `figure` on or off. Without the last one there is no meter: it
    /// is off, and both are back when it is turned on.
    pub fn with(mut self, figure: Figure, on: bool) -> Self {
        match figure {
            Figure::Cpu => self.cpu = on,
            Figure::Memory => self.memory = on,
        }
        if self.cpu || self.memory {
            self
        } else {
            Self::default()
        }
    }
}

/// Where Gentle Shell's processes hang from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Roots {
    /// The app itself.
    pub app: u32,
    /// This computer's server, while one runs.
    pub server: Option<u32>,
}

/// The whole of Gentle Shell at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reading {
    /// Share of all the cores together, 0 to 100.
    pub cpu: f32,
    /// Bytes.
    pub memory: u64,
}

/// Add up `table`: each process that is one of `roots` or runs under one,
/// once.
pub fn read(table: &[Process], roots: Roots, cores: usize) -> Reading {
    let by_pid: HashMap<u32, &Process> = table.iter().map(|p| (p.pid, p)).collect();
    let ours = |process: &Process| {
        let mut at = process;
        // No climb is longer than the table: two that name each other as
        // their parent end it.
        for _ in 0..table.len() {
            if at.pid == roots.app || Some(at.pid) == roots.server {
                return true;
            }
            // The pid a child kept of a parent that ended may be a younger
            // program's by now.
            let parent = at.parent.and_then(|pid| by_pid.get(&pid));
            match parent.filter(|parent| parent.started <= at.started) {
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    };
    let mut reading = Reading::default();
    for process in table.iter().filter(|process| ours(process)) {
        reading.cpu += process.cpu;
        reading.memory += process.rss;
    }
    reading.cpu /= cores.max(1) as f32;
    reading
}

/// Percent of one core a process used in `elapsed`, from all the CPU time it
/// had used `before` and has `now`; `None` before for one born since.
pub fn core_percent(before: Option<Duration>, now: Duration, elapsed: Duration) -> f32 {
    if elapsed.is_zero() {
        return 0.;
    }
    let used = now.saturating_sub(before.unwrap_or_default());
    (used.as_secs_f64() / elapsed.as_secs_f64() * 100.) as f32
}

/// How much of the computer something takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Normal,
    /// Over half of it.
    High,
    /// Over three quarters.
    Critical,
}

impl Level {
    /// Of a share from 0 to 100.
    pub fn of(share: f32) -> Self {
        match share {
            s if s > 75. => Self::Critical,
            s if s > 50. => Self::High,
            _ => Self::Normal,
        }
    }
}

/// `memory`'s share of `total`, 0 to 100.
pub fn share(memory: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.;
    }
    (memory as f64 / total as f64 * 100.) as f32
}

/// The text that takes the most room of those [`percent`] writes, and of
/// those [`memory`] does: a figure's place is as wide as them, so nothing
/// moves as it changes.
pub const WIDEST_SHARE: &str = "100\u{a0}%";
pub const WIDEST_MEMORY: &str = "00.0\u{a0}GB";

/// A share as "9 %", the way the language writes it (`pattern`, "{} %").
pub fn percent(share: f32, pattern: &str) -> String {
    pattern.replace("{}", &format!("{:.0}", share.clamp(0., 100.)))
}

/// Bytes as "174 MB" or "2,6 GB" (of 1024 MB, as Activity Monitor counts
/// them), with the language's decimal `point`. The space doesn't break.
pub fn memory(bytes: u64, point: &str) -> String {
    let mb = bytes as f64 / f64::from(1 << 20);
    let gb = mb / 1024.;
    if mb < 999.5 {
        format!("{mb:.0}\u{a0}MB")
    } else if gb < 99.95 {
        format!("{}\u{a0}GB", format!("{gb:.1}").replace('.', point))
    } else {
        format!("{gb:.0}\u{a0}GB")
    }
}

/// How much of the meter the title bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    Full,
    /// Its icons, without the figures.
    Icons,
    #[default]
    Hidden,
}

/// How wide the meter is whole and with only its icons (px at 100 %).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Need {
    pub full: f32,
    pub icons: f32,
}

/// What stays free at the title bar's left for the workspace and its tabs
/// while the figures show, and while only the icons do (px at 100 %).
pub const ROOM_WITH_FIGURES: f32 = 300.;
pub const ROOM_WITH_ICONS: f32 = 160.;

/// What of the meter fits in a title bar `bar` wide whose other buttons take
/// `others` (px at 100 %): the figures yield first, then the icons, so no
/// button is ever pushed out by them.
pub fn fit(bar: f32, others: f32, need: Need) -> Fit {
    let room = bar - others;
    if room >= need.full + ROOM_WITH_FIGURES {
        Fit::Full
    } else if room >= need.icons + ROOM_WITH_ICONS {
        Fit::Icons
    } else {
        Fit::Hidden
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;

    fn process(pid: u32, parent: u32, cpu: f32, mb: u64) -> Process {
        Process {
            pid,
            parent: (parent != 0).then_some(parent),
            name: String::new(),
            cpu,
            rss: mb * MB,
            started: 100,
        }
    }

    const ROOTS: Roots = Roots {
        app: 10,
        server: Some(20),
    };

    #[test]
    fn every_process_under_the_app_or_its_server_counts_once() {
        // The app (10) with a terminal's shell (11), its command (12) and the
        // bridge (13) that started the server (20), whose agents are 21 and
        // 22; 21 has a subagent (23) that runs a build (24). 30 is another
        // program's.
        let mut table = vec![
            process(1, 0, 90., 900),
            process(10, 1, 20., 100),
            process(11, 10, 0., 5),
            process(12, 11, 10., 50),
            process(13, 10, 0., 1),
            process(20, 13, 0., 15),
            process(21, 20, 40., 200),
            process(22, 20, 0., 150),
            process(23, 21, 20., 300),
            process(24, 23, 100., 1500),
            process(30, 1, 100., 4000),
        ];
        // Of all the cores together: 190 % of one core is 19 % of ten.
        let whole = Reading {
            cpu: 19.,
            memory: 2321 * MB,
        };
        assert_eq!(read(&table, ROOTS, 10), whole);
        // The same with a server that outlived the app that started it.
        table[5].parent = Some(1);
        assert_eq!(read(&table, ROOTS, 10), whole);
        // Without one there is only the app and what it runs.
        let alone = Roots {
            server: None,
            ..ROOTS
        };
        assert_eq!(read(&table, alone, 10).memory, 156 * MB);
        assert_eq!(read(&table, alone, 0).cpu, 30.);
    }

    #[test]
    fn a_pid_used_again_makes_no_program_ours() {
        let app = process(10, 1, 0., 100);
        let server = process(20, 1, 0., 15);
        // A process older than the one that has its parent's pid isn't its
        // child, and two that name each other end the climb.
        let orphan = Process {
            started: 50,
            ..process(40, 10, 0., 500)
        };
        let loops = [process(50, 51, 0., 500), process(51, 50, 0., 500)];
        let table: Vec<Process> = [app, server, orphan].into_iter().chain(loops).collect();
        assert_eq!(read(&table, ROOTS, 4).memory, 115 * MB);
    }

    #[test]
    fn a_processs_cpu_is_what_it_used_between_two_readings() {
        let ms = Duration::from_millis;
        assert_eq!(core_percent(Some(ms(500)), ms(1500), ms(2000)), 50.);
        // Born since: all it used. Its clock never goes back.
        assert_eq!(core_percent(None, ms(4000), ms(2000)), 200.);
        assert_eq!(core_percent(Some(ms(900)), ms(100), ms(2000)), 0.);
        assert_eq!(core_percent(None, ms(100), Duration::ZERO), 0.);
    }

    #[test]
    fn the_color_changes_over_half_and_over_three_quarters() {
        for (share, level) in [
            (0., Level::Normal),
            (50., Level::Normal),
            (50.1, Level::High),
            (75., Level::High),
            (75.1, Level::Critical),
            (100., Level::Critical),
        ] {
            assert_eq!(Level::of(share), level, "{share}");
        }
        assert_eq!(Level::of(share(9 * GB, 16 * GB)), Level::High);
        assert_eq!(Level::of(share(13 * GB, 16 * GB)), Level::Critical);
        assert_eq!(share(GB, 0), 0.);
    }

    #[test]
    fn figures_are_written_short_in_each_language() {
        let (es, en) = ("{}\u{a0}%", "{}%");
        assert_eq!(percent(9.4, es), "9\u{a0}%");
        assert_eq!(percent(9.4, en), "9%");
        assert_eq!(percent(130., es), WIDEST_SHARE);

        let gb = |n: f64| (n * GB as f64) as u64;
        assert_eq!(memory(174 * MB, ","), "174\u{a0}MB");
        assert_eq!(memory(999 * MB, ","), "999\u{a0}MB");
        assert_eq!(memory(1000 * MB, ","), "1,0\u{a0}GB");
        assert_eq!(memory(gb(2.6), ","), "2,6\u{a0}GB");
        assert_eq!(memory(gb(2.6), "."), "2.6\u{a0}GB");
        assert_eq!(memory(gb(99.97), ","), "100\u{a0}GB");
        // No figure is wider than the room kept for it.
        for n in [1, 9, 10, 100, 999, 1000, 9_999, 99_999, 101_000, 1_000_000] {
            let wide = memory(n * MB, ",").chars().count();
            assert!(wide <= WIDEST_MEMORY.chars().count(), "{n} MB");
        }
    }

    #[test]
    fn it_is_off_until_it_is_turned_on() {
        assert!(!Setting::from_json(None).measures());
        assert!(!Setting::from_json(Some(&json!("yes"))).measures());
        let on = Setting::from_json(None).turned(true);
        assert!(on.measures() && on.cpu && on.memory);
        assert_eq!(Setting::from_json(Some(&on.to_json())), on);

        // Each figure by itself; the last one turned off turns it all off,
        // and turning it on again brings both back.
        let memory = on.with(Figure::Cpu, false);
        assert_eq!(
            (memory.show, memory.cpu, memory.memory),
            (true, false, true)
        );
        assert_eq!(Setting::from_json(Some(&memory.to_json())), memory);
        let none = memory.with(Figure::Memory, false);
        assert!(!none.measures());
        assert_eq!(none.turned(true), on);
        // Off by its switch, it remembers the choice.
        assert_eq!(memory.turned(false).turned(true), memory);
        // One saved with no figure measures nothing either.
        let odd = json!({"show": true, "cpu": false, "memory": false});
        assert!(!Setting::from_json(Some(&odd)).measures());
    }

    #[test]
    fn the_figures_go_before_the_icons_and_those_before_a_button() {
        let need = Need {
            full: 160.,
            icons: 60.,
        };
        let others = 200.;
        let full = others + need.full + ROOM_WITH_FIGURES;
        let icons = others + need.icons + ROOM_WITH_ICONS;
        assert!(icons < full);
        assert_eq!(fit(full, others, need), Fit::Full);
        assert_eq!(fit(full - 1., others, need), Fit::Icons);
        assert_eq!(fit(icons, others, need), Fit::Icons);
        assert_eq!(fit(icons - 1., others, need), Fit::Hidden);
        // Another button in the bar counts too.
        assert_eq!(fit(full, others + 32., need), Fit::Icons);
    }
}
