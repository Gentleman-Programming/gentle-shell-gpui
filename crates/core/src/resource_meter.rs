//! The CPU and memory meter: which processes are Gentle Shell's, the figures
//! and how they are written, their color, and how much of the meter the title
//! bar has room for. The app measures (`features/resource_meter`); nothing
//! here reads the system.

use std::collections::{HashMap, HashSet};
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

/// A process, by its pid and when it started: pids are used again.
pub type Key = (u32, u64);

pub fn key(process: &Process) -> Key {
    (process.pid, process.started)
}

/// What the processes without a parent said when asked whether this app's
/// agents or terminals started them; `None` is one that can't tell.
pub type Asked = HashMap<Key, Option<bool>>;

/// A process and those it runs under, up to one of the roots or to one
/// without a parent.
struct Line<'a> {
    up: Vec<&'a Process>,
    rooted: bool,
}

impl<'a> Line<'a> {
    fn all(table: &'a [Process], roots: Roots) -> impl Iterator<Item = Self> {
        let by_pid: HashMap<u32, &Process> = table.iter().map(|p| (p.pid, p)).collect();
        table.iter().map(move |process| {
            let mut up = vec![process];
            loop {
                let at = up[up.len() - 1];
                if at.pid == roots.app || Some(at.pid) == roots.server {
                    return Self { up, rooted: true };
                }
                // The pid a child kept of a parent that ended may be a
                // younger program's by now. Two that name each other as
                // their parent end the climb.
                let parent = at.parent.and_then(|pid| by_pid.get(&pid).copied());
                let parent = parent.filter(|parent| {
                    parent.started <= at.started
                        && !adopts(parent)
                        && up.iter().all(|below| below.pid != parent.pid)
                });
                match parent {
                    Some(parent) => up.push(parent),
                    None => return Self { up, rooted: false },
                }
            }
        })
    }

    /// Who answers for the process: the furthest up that can tell, or that
    /// wasn't asked yet.
    fn teller(&self, asked: &Asked) -> Option<Key> {
        let mut down = self.up.iter().rev().map(|process| key(process));
        down.find(|key| asked.get(key) != Some(&None))
    }
}

/// Whether the system gives `process` the children of those that end: on
/// macOS and Linux process 1, or a Linux session's own `systemd`. Windows
/// gives them to nobody.
fn adopts(process: &Process) -> bool {
    process.pid == 1 || process.name == "systemd"
}

/// Those of `table` to ask, before [`ours`], whether this app's agents or
/// terminals started them: one without a parent, and what it runs if it
/// can't tell. To call again until there are none.
pub fn unasked(table: &[Process], roots: Roots, asked: &Asked) -> HashSet<Key> {
    Line::all(table, roots)
        .filter(|line| !line.rooted)
        .filter_map(|line| line.teller(asked))
        .filter(|teller| !asked.contains_key(teller))
        .collect()
}

/// Which of `table` are Gentle Shell's: each of `roots`, what runs under
/// one, and what lost its parent and said so in `asked`.
pub fn ours(table: &[Process], roots: Roots, asked: &Asked) -> HashSet<Key> {
    let mut ours = HashSet::new();
    let mut cannot_tell = Vec::new();
    for line in Line::all(table, roots) {
        let teller = line.teller(asked);
        let said = teller.and_then(|teller| asked.get(&teller).copied().flatten());
        if line.rooted || said == Some(true) {
            // Those above that can't tell are the ones that started it.
            ours.extend(line.up.iter().map(|process| key(process)));
        } else if teller.is_none() {
            cannot_tell.push(line);
        }
    }
    // One that can't tell is of who started it.
    cannot_tell.retain(|line| line.up.iter().any(|process| ours.contains(&key(process))));
    ours.extend(cannot_tell.iter().map(|line| key(line.up[0])));
    ours
}

/// Add up those of `table` that are `ours`.
pub fn read(table: &[Process], ours: &HashSet<Key>, cores: usize) -> Reading {
    let mut reading = Reading::default();
    for process in table.iter().filter(|process| ours.contains(&key(process))) {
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

/// What of the meter fits in a title bar `bar` wide where all the rest needs
/// `others` (px at 100 %): the figures yield first, then the icons, so
/// neither takes the room of a button or of the tabs.
pub fn fit(bar: f32, others: f32, need: Need) -> Fit {
    let room = bar - others;
    if room >= need.full {
        Fit::Full
    } else if room >= need.icons {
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

    /// Read `table`, asking each process that has to be asked what `says`
    /// has of it, by its pid; with how many were asked.
    fn read_asking(table: &[Process], says: &[(u32, Option<bool>)]) -> (Reading, Vec<u32>) {
        let (mut asked, mut whom) = (Asked::new(), Vec::new());
        loop {
            let ask = unasked(table, ROOTS, &asked);
            if ask.is_empty() {
                break;
            }
            for (pid, started) in ask {
                let said = says.iter().find(|(whose, _)| *whose == pid);
                asked.insert((pid, started), said.and_then(|(_, said)| *said));
                whom.push(pid);
            }
        }
        whom.sort_unstable();
        (read(table, &ours(table, ROOTS, &asked), 1), whom)
    }

    fn read_tree(table: &[Process], roots: Roots, cores: usize) -> Reading {
        read(table, &ours(table, roots, &Asked::new()), cores)
    }

    /// Under Git Bash on Windows a process in the middle ends and its
    /// children keep its pid: nobody's, or a younger program's.
    #[test]
    fn what_a_script_leaves_running_counts() {
        let started = |started, process| Process { started, ..process };
        let app = process(10, 1, 0., 100);
        // Its shell (40) with what it runs (41, 42), whose parent (99) ended.
        let branch = [
            process(40, 99, 0., 10),
            process(41, 40, 100., 1000),
            process(42, 40, 100., 30),
        ];
        let ours = [(40, Some(true))];
        let whole = Reading {
            cpu: 200.,
            memory: 1140 * MB,
        };
        let mut table = vec![app.clone()];
        table.extend(branch.clone());
        assert_eq!(read_asking(&table, &ours), (whole, vec![40]));
        // That pid is a program's that started later, even one of ours.
        for parent in [1, 10] {
            let later = started(200, process(99, parent, 0., 0));
            let mut table = table.clone();
            table.push(later);
            let mut whom = vec![40];
            whom.extend((parent == 1).then_some(99));
            assert_eq!(read_asking(&table, &ours), (whole, whom));
        }
        // Somebody else's.
        let alone = Reading {
            cpu: 0.,
            memory: 100 * MB,
        };
        for said in [Some(false), None] {
            let (reading, _) = read_asking(&table, &[(40, said), (41, said), (42, said)]);
            assert_eq!(reading, alone, "{said:?}");
        }
    }

    /// macOS gives an orphan to process 1, and a Linux session to its own
    /// `systemd`: neither answers for what it was given.
    #[test]
    fn what_the_system_adopts_is_asked_itself() {
        let named = |name: &str, process| Process {
            name: name.into(),
            ..process
        };
        let table = [
            named("launchd", process(1, 0, 0., 20)),
            process(10, 1, 0., 100),
            process(40, 1, 0., 10),
            process(41, 40, 0., 5),
            named("systemd", process(50, 1, 0., 20)),
            process(51, 50, 0., 7),
            process(52, 50, 0., 900),
            process(53, 52, 0., 900),
        ];
        let says = [
            (1, Some(false)),
            (40, Some(true)),
            (50, Some(false)),
            (51, Some(true)),
            (52, Some(false)),
        ];
        let (reading, whom) = read_asking(&table, &says);
        assert_eq!(reading.memory, 122 * MB);
        assert_eq!(whom, [1, 40, 50, 51, 52], "once each, and only orphans");
    }

    /// Git Bash's programs and macOS's own don't tell: what they run does,
    /// for them too.
    #[test]
    fn one_that_cannot_tell_is_told_by_what_it_runs() {
        let table = [
            process(10, 1, 0., 100),
            process(40, 99, 0., 10),
            process(41, 40, 0., 20),
            process(42, 41, 0., 1000),
            // Another one it runs that can't tell, and a copy of the app.
            process(43, 40, 0., 3),
            process(44, 40, 0., 500),
            // Nobody knows whose.
            process(60, 98, 0., 700),
        ];
        let says = [(42, Some(true)), (44, Some(false))];
        let (reading, whom) = read_asking(&table, &says);
        assert_eq!(reading.memory, 1133 * MB);
        assert_eq!(whom, [40, 41, 42, 43, 44, 60]);
    }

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
        assert_eq!(read_tree(&table, ROOTS, 10), whole);
        // The same with a server that outlived the app that started it.
        table[5].parent = Some(1);
        assert_eq!(read_tree(&table, ROOTS, 10), whole);
        // Without one there is only the app and what it runs.
        let alone = Roots {
            server: None,
            ..ROOTS
        };
        assert_eq!(read_tree(&table, alone, 10).memory, 156 * MB);
        assert_eq!(read_tree(&table, alone, 0).cpu, 30.);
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
        assert_eq!(read_tree(&table, ROOTS, 4).memory, 115 * MB);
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
    fn the_figures_go_before_the_icons_and_those_before_the_rest() {
        let need = Need {
            full: 160.,
            icons: 60.,
        };
        let others = 600.;
        let (full, icons) = (others + need.full, others + need.icons);
        assert_eq!(fit(full, others, need), Fit::Full);
        assert_eq!(fit(full - 1., others, need), Fit::Icons);
        assert_eq!(fit(icons, others, need), Fit::Icons);
        assert_eq!(fit(icons - 1., others, need), Fit::Hidden);
        // Another button in the bar counts too.
        assert_eq!(fit(full, others + 32., need), Fit::Icons);
    }
}
