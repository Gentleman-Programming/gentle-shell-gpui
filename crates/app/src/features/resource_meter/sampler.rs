//! Measuring, off the UI thread: the process table, whose each process is
//! (`gentle_core::resource_meter`) and which one is this computer's server.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gentle_core::diagnostics::Process;
use gentle_core::resource_meter::{Reading, Roots, core_percent, read};

use crate::features::diagnostics::processes::{self, ProcessTable};
use crate::platform::process_use::process_use;
use crate::shared::data_dir;

/// The server's program, and the variable that says where its state is.
const SERVER: &str = "gentle-shell-server";
const SERVER_DIR: &str = "GENTLE_SHELL_SERVER_DIR";
/// What the state's folder depends on (`state`).
const STATE: [&str; 4] = [
    SERVER_DIR,
    if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "XDG_STATE_HOME"
    },
    "HOME",
    "USERPROFILE",
];
/// Linux keeps this much of a process's name.
const SHORT_NAME: usize = 15;

/// The computer the figures are a share of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Computer {
    pub cores: usize,
    /// Bytes.
    pub memory: u64,
}

pub(super) struct Sample {
    pub reading: Reading,
    /// CPU use takes two readings: the first one has none.
    pub cpu_known: bool,
    pub computer: Computer,
}

/// Measures one time after another; it is dropped while nobody looks.
pub(super) struct Sampler {
    system: Source,
    /// It measured once.
    before: bool,
}

pub(super) enum Source {
    Computer(Box<Local>),
    /// What a test says there is.
    #[cfg(test)]
    Told(super::tests::Told),
}

impl Default for Source {
    fn default() -> Self {
        Self::Computer(Box::default())
    }
}

impl Sampler {
    pub fn new(system: Source) -> Self {
        Self {
            system,
            before: false,
        }
    }

    /// Measure now.
    pub fn sample(&mut self) -> Sample {
        let (app, server, table, computer) = match &mut self.system {
            Source::Computer(local) => {
                let table = local.processes();
                let server = local.server(&table);
                (std::process::id(), server, table, local.computer())
            }
            #[cfg(test)]
            Source::Told(told) => told.read(),
        };
        Sample {
            reading: read(&table, Roots { app, server }, computer.cores),
            cpu_known: std::mem::replace(&mut self.before, true),
            computer,
        }
    }
}

/// This computer's processes.
pub(super) struct Local {
    table: ProcessTable,
    /// On macOS, all the CPU time each process had used by the last reading,
    /// with when it started, and when that was.
    used: HashMap<u32, (u64, Duration)>,
    read_at: Option<Instant>,
    /// Which processes of the server's program are this app's server, by pid
    /// and start.
    servers: HashMap<(u32, u64), bool>,
    computer: Option<Computer>,
}

impl Default for Local {
    fn default() -> Self {
        // macOS tells more than the table does (`process_use`).
        let table = if cfg!(target_os = "macos") {
            ProcessTable::bare()
        } else {
            ProcessTable::new()
        };
        Self {
            table,
            used: HashMap::new(),
            read_at: None,
            servers: HashMap::new(),
            computer: None,
        }
    }
}

impl Local {
    fn computer(&mut self) -> Computer {
        *self.computer.get_or_insert_with(|| Computer {
            // `available_parallelism` is what this process may use, which a
            // container or an affinity makes less than the computer's.
            cores: self.table.cores().unwrap_or_else(|| {
                std::thread::available_parallelism().map_or(1, |allowed| allowed.get())
            }),
            memory: processes::total_memory(),
        })
    }

    /// Every process with what it used since the last reading. On macOS the
    /// memory is Activity Monitor's (its footprint), and the CPU counts
    /// what started and ran between two readings too; elsewhere it is the
    /// resident memory, and the CPU of what both readings saw.
    fn processes(&mut self) -> Vec<Process> {
        self.table.refresh();
        let mut table = self.table.list();
        if !cfg!(target_os = "macos") {
            return table;
        }
        let now = Instant::now();
        let elapsed = self.read_at.replace(now).map(|before| now - before);
        let mut used = HashMap::with_capacity(table.len());
        for process in &mut table {
            let Some((memory, cpu)) = process_use(process.pid) else {
                continue;
            };
            let before = self.used.get(&process.pid);
            let before = before.filter(|(started, _)| *started == process.started);
            process.rss = memory;
            process.cpu = elapsed.map_or(0., |elapsed| {
                core_percent(before.map(|(_, cpu)| *cpu), cpu, elapsed)
            });
            used.insert(process.pid, (process.started, cpu));
        }
        self.used = used;
        table
    }

    /// The server this app's agents run in: a process of its own, that isn't
    /// always under the app. Another copy of the app has its own, with its
    /// state elsewhere.
    fn server(&mut self, table: &[Process]) -> Option<u32> {
        let found: Vec<(u32, u64)> = table
            .iter()
            .filter(|process| is_server(&process.name))
            .map(|process| (process.pid, process.started))
            .collect();
        first_ours(&mut self.servers, &found, is_ours)
    }
}

/// The first of `found` that is this app's server, by what is `known` of each
/// or by asking; what can't be read is asked again the next time.
fn first_ours(
    known: &mut HashMap<(u32, u64), bool>,
    found: &[(u32, u64)],
    ask: impl Fn(u32) -> Option<bool>,
) -> Option<u32> {
    known.retain(|server, _| found.contains(server));
    let ours = found.iter().find(|server| {
        let read = known.get(server).copied().or_else(|| ask(server.0));
        if let Some(ours) = read {
            known.insert(**server, ours);
        }
        read == Some(true)
    });
    ours.map(|(pid, _)| *pid)
}

fn is_server(name: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name == SERVER || (name.len() == SHORT_NAME && SERVER.starts_with(name))
}

/// Whether process `pid`, of the server's program, is the server this app
/// joins: this user's, it runs as one, not as a bridge to it, and keeps its
/// state where this app's does. `None` when it can't be read.
fn is_ours(pid: u32) -> Option<bool> {
    let os = std::env::consts::OS;
    let ours = if data_dir::overridden() {
        data_dir::app().map(|dir| dir.join("server"))
    } else {
        state(STATE.map(std::env::var_os), os)
    };
    let its = processes::launch(pid, STATE)?;
    Some(its.this_users && serves(&its.arguments, state(its.values, os), ours))
}

fn serves(arguments: &[OsString], its: Option<PathBuf>, ours: Option<PathBuf>) -> bool {
    arguments.get(1).is_some_and(|action| action == "run") && its.is_some() && its == ours
}

/// Where a server keeps its state on system `os` with these values of
/// [`STATE`], as `Paths::resolve` in `crates/server/src/paths.rs` finds it.
fn state(said: [Option<OsString>; 4], os: &str) -> Option<PathBuf> {
    let said = said.map(|value| value.filter(|value| !value.is_empty()).map(PathBuf::from));
    let [dir, folder, home, profile] = said;
    if dir.is_some() {
        return dir;
    }
    let home = |under: &str| Some(home.or(profile)?.join(under));
    let folder = match os {
        "macos" => home("Library/Application Support"),
        "windows" => folder.or_else(|| home("AppData/Local")),
        _ => (folder.filter(|folder| folder.is_absolute())).or_else(|| home(".local/state")),
    };
    Some(folder?.join(SERVER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_the_one_that_runs_with_this_apps_state() {
        assert!(is_server("gentle-shell-server"));
        assert!(is_server("gentle-shell-server.exe"));
        assert!(is_server("gentle-shell-se"), "Linux cuts it");
        assert!(!is_server("gentle-shell-gpui"));
        assert!(!is_server("gentle-shell"));

        let run = ["/bin/gentle-shell-server", "run", "--port", "1"].map(OsString::from);
        let bridge = ["/bin/gentle-shell-server", "stdio"].map(OsString::from);
        let dir = |dir: &str| Some(PathBuf::from(dir));
        assert!(serves(&run, dir("/state"), dir("/state")));
        assert!(!serves(&run, dir("/copy"), dir("/state")), "another copy's");
        assert!(!serves(&bridge, dir("/state"), dir("/state")));
        assert!(!serves(&run, None, None));
        assert!(!serves(&[], dir("/state"), dir("/state")));
    }

    #[test]
    fn a_servers_state_is_where_its_system_puts_it() {
        let at = |os: &str, said: [&str; 4]| state(said.map(|value| Some(value.into())), os);
        let under = |dir: &str| Some(PathBuf::from(dir).join(SERVER));
        // Absolute on the system the test runs on: `/xdg` isn't on Windows.
        let xdg = if cfg!(windows) { "C:\\xdg" } else { "/xdg" };
        assert_eq!(at("linux", ["", xdg, "/me", ""]), under(xdg));
        assert_eq!(at("linux", ["", "", "/me", ""]), under("/me/.local/state"));
        let relative = at("linux", ["", "rel", "/me", ""]);
        assert_eq!(relative, under("/me/.local/state"));
        let mac = under("/me/Library/Application Support");
        assert_eq!(at("macos", ["", xdg, "/me", ""]), mac);
        assert_eq!(at("windows", ["", "/local", "/me", ""]), under("/local"));
        let profile = at("windows", ["", "", "", "/me"]);
        assert_eq!(profile, under("/me/AppData/Local"));
        for os in ["linux", "macos", "windows"] {
            let said = at(os, ["/copy", xdg, "/me", "/me"]);
            assert_eq!(said, Some(PathBuf::from("/copy")));
            assert_eq!(at(os, [""; 4]), None);
        }
    }

    #[test]
    fn a_server_that_could_not_be_read_is_asked_again() {
        let asked = std::cell::Cell::new(0);
        let mut known = HashMap::new();
        let mut first = |found: &[(u32, u64)], answer: Option<bool>| {
            asked.set(0);
            let ours = first_ours(&mut known, found, |_| {
                asked.set(asked.get() + 1);
                answer
            });
            (ours, asked.get())
        };
        assert_eq!(first(&[(7, 1)], None), (None, 1));
        assert_eq!(first(&[(7, 1)], Some(true)), (Some(7), 1));
        // What was read is kept, for that process only.
        assert_eq!(first(&[(7, 1)], None), (Some(7), 0));
        assert_eq!(first(&[(7, 2)], Some(false)), (None, 1));
        assert_eq!(first(&[(7, 2)], Some(true)), (None, 0));
    }

    /// The real system: this process and a child of it, with what both hold,
    /// and how this one was started.
    #[test]
    fn this_computer_is_measured() {
        // One process, with none of its own: killed, nothing is left.
        let (program, arguments): (_, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "30", "127.0.0.1"])
        } else {
            ("sleep", &["30"])
        };
        let mut child = pi_rpc::command(program)
            .args(arguments)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut local = Local::default();
        let table = local.processes();
        let _ = child.kill();
        let _ = child.wait();

        let own = std::process::id();
        let find = |pid| table.iter().find(|process| process.pid == pid);
        let (app, below) = (find(own).unwrap(), find(child.id()).unwrap());
        assert_eq!(below.parent, Some(own));
        assert!(app.rss > 1 << 20, "{app:?}");
        assert!(below.rss > 0 && below.rss < app.rss, "{below:?}");
        let computer = local.computer();
        assert!(computer.cores > 0 && computer.memory > 1 << 30);
        // The computer's, never fewer than this process may use.
        let mut full = ProcessTable::new();
        full.refresh();
        let allowed = std::thread::available_parallelism().unwrap().get();
        assert!(full.cores().is_none_or(|cores| cores >= allowed));
        // macOS doesn't count them there, and allows them all.
        assert!(full.cores().is_some() || cfg!(target_os = "macos"));
        let roots = Roots {
            app: own,
            server: None,
        };
        let all = read(&table, roots, computer.cores);
        assert!(all.memory >= app.rss + below.rss);

        // Windows doesn't write that name the same everywhere.
        let launch = processes::launch(own, ["PATH"]).unwrap();
        assert!(launch.this_users && !launch.arguments.is_empty());
        assert!(launch.values[0].is_some() || cfg!(windows));
        // Process 1 is the system's: another user's.
        #[cfg(unix)]
        // SAFETY: it only says who runs this.
        if unsafe { libc::geteuid() } != 0 {
            let first = processes::launch(1, ["PATH"]);
            assert!(first.is_none_or(|first| !first.this_users));
        }
    }
}
