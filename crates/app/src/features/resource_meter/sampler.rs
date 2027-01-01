//! Measuring, off the UI thread: the process table, whose each process is
//! (`gentle_core::resource_meter`) and which one is this computer's server.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gentle_core::diagnostics::Process;
use gentle_core::resource_meter::{Key, Known, Meter, Reading, Roots, Said, core_percent, key};

use crate::features::diagnostics::processes::{self, Launch, ProcessTable};
use crate::platform::instance;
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
/// The memory measured is the resident one, where what several processes
/// share counts in each; macOS tells what is only theirs.
pub(super) const RESIDENT: bool = !cfg!(target_os = "macos");
/// The app's program.
const APP: &str = "gentle-shell-gpui";
/// Linux keeps this much of a process's name.
const SHORT_NAME: usize = 15;
/// What tells whose a process without a parent is ([`started`]).
const STARTED: [&str; 6] = [
    instance::STARTED_BY_ENV,
    instance::AGENT_ENV,
    data_dir::OVERRIDE,
    // Any whole environment has it.
    if cfg!(windows) { "USERPROFILE" } else { "HOME" },
    // Gentle Shell gives it to what its agents run, but not to a `!command`.
    "PI_SESSION_FILE",
    instance::TERMINAL_ENV,
];
/// How long, in seconds, a process that can't be read is asked again: one
/// that is starting may have nothing to read yet.
const STARTING: u64 = 10;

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
    meter: Meter,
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
            meter: Meter::default(),
            before: false,
        }
    }

    /// Measuring again after a rest: the CPU used meanwhile isn't now's.
    pub fn resume(&mut self) {
        self.before = false;
    }

    /// Measure now. `known` are the conversations and terminals the app can
    /// name; `unnamed`, that the server doesn't say which its agents are.
    pub fn sample(&mut self, known: Vec<Known>, unnamed: bool) -> Sample {
        let (app, server, table, computer) = match &mut self.system {
            Source::Computer(local) => {
                let table = local.processes();
                let server = local.server(&table);
                (std::process::id(), server, table, local.computer())
            }
            #[cfg(test)]
            Source::Told(told) => told.read(),
        };
        let roots = Roots {
            app,
            server,
            known,
            unnamed,
        };
        match &self.system {
            Source::Computer(local) => local.ask(&table, &roots, &mut self.meter),
            #[cfg(test)]
            Source::Told(told) => self.meter.asked = told.asked(),
        }
        Sample {
            reading: self.meter.read(&table, &roots, computer.cores),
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
    servers: HashMap<Key, bool>,
    /// What this app gives those it starts to tell them by; none in most
    /// tests, where nobody is asked.
    mark: Option<Mark>,
    computer: Option<Computer>,
}

/// This app as a process it started has it in its environment.
struct Mark {
    record: PathBuf,
    /// An isolated copy's own data folder.
    data: Option<OsString>,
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
            mark: instance::record_path().map(|record| Mark {
                record,
                data: std::env::var_os(data_dir::OVERRIDE).filter(|dir| !dir.is_empty()),
            }),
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
        let found: Vec<Key> = table
            .iter()
            .filter(|process| runs(&process.name, SERVER))
            .map(key)
            .collect();
        first_ours(&mut self.servers, &found, is_ours)
    }

    /// Asks those of `table` that lost their parent who started them, once
    /// each, for `meter` to read it.
    fn ask(&self, table: &[Process], roots: &Roots, meter: &mut Meter) {
        let Some(mark) = &self.mark else {
            return;
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_secs());
        let alive: HashSet<Key> = table.iter().map(key).collect();
        meter.asked.retain(|process, said| {
            alive.contains(process) && (*said != Said::Unknown || process.1 + STARTING < now)
        });
        // Another copy of the app, opened by one of this one's agents.
        let copies = (table.iter())
            .filter(|process| process.pid != roots.app && runs(&process.name, APP))
            .map(|process| (key(process), Said::Theirs));
        meter.asked.extend(copies);
        loop {
            let ask = meter.unasked(table, roots);
            if ask.is_empty() {
                break;
            }
            let pids: Vec<u32> = ask.iter().map(|(pid, _)| *pid).collect();
            let mut launches = processes::launches(&pids, STARTED);
            for process in ask {
                let its = launches.remove(&process.0);
                let said = its.map_or(Said::Unknown, |its| started(its, mark));
                meter.asked.insert(process, said);
            }
        }
    }
}

/// What `its` environment says of who started it, `mark` being what this
/// app's agents and terminals give.
fn started(its: Launch<6>, mark: &Mark) -> Said {
    // One whose user can't be read isn't this one's.
    if its.this_users != Some(true) {
        return Said::Theirs;
    }
    let given = |value: Option<OsString>| value.filter(|value| !value.is_empty());
    let [started_by, agents, data, home, session, terminal] = its.values.map(given);
    match started_by.or(agents) {
        // Another copy an agent of this one opened has its folder besides.
        Some(record) if mark.record == Path::new(&record) && data == mark.data => {
            let marks = [session, terminal].into_iter().flatten();
            Said::Ours(marks.filter_map(|mark| mark.into_string().ok()).collect())
        }
        // Git Bash gives its own programs a handful of variables, and macOS
        // tells nobody those of the system's programs.
        None if home.is_none() => Said::Unknown,
        _ => Said::Theirs,
    }
}

/// The first of `found` that is this app's server, by what is `known` of each
/// or by asking; what can't be read is asked again the next time.
fn first_ours(
    known: &mut HashMap<Key, bool>,
    found: &[Key],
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

/// Whether a process called `name` runs `program`.
fn runs(name: &str, program: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name == program || (name.len() == SHORT_NAME && program.starts_with(name))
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
    serves_us(its, ours, os)
}

/// [`is_ours`], from what was read of it: one whose user can't be read may be
/// told later.
fn serves_us(its: Launch<4>, ours: Option<PathBuf>, os: &str) -> Option<bool> {
    Some(its.this_users? && serves(&its.arguments, state(its.values, os), ours))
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
    use gentle_core::resource_meter::Owner;

    use super::*;

    #[test]
    fn the_server_is_the_one_that_runs_with_this_apps_state() {
        let is_server = |name| runs(name, SERVER);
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
    fn a_server_whose_user_cannot_be_read_is_not_told_yet() {
        let its = |this_users| Launch {
            this_users,
            arguments: ["/bin/gentle-shell-server", "run"]
                .map(OsString::from)
                .into(),
            values: ["/state", "", "", ""].map(|value| Some(value.into())),
        };
        let ours = Some(PathBuf::from("/state"));
        let told = |this_users| serves_us(its(this_users), ours.clone(), "linux");
        assert_eq!(told(None), None);
        assert_eq!(told(Some(true)), Some(true));
        assert_eq!(told(Some(false)), Some(false));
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

    #[test]
    fn its_environment_tells_who_started_it() {
        let mark = |data: Option<&str>| Mark {
            record: "/data/instance.json".into(),
            data: data.map(OsString::from),
        };
        let (app, copy) = (mark(None), mark(Some("/copy")));
        let (ours, theirs) = ("/data/instance.json", "/copy/instance.json");
        let all = |values: [&str; 6], mark: &Mark| {
            let its = Launch {
                this_users: Some(true),
                arguments: Vec::new(),
                values: values.map(|value| (!value.is_empty()).then(|| value.into())),
            };
            started(its, mark)
        };
        // Without a mark of who, in this app.
        let says = |[by, agents, data, home]: [&str; 4], mark: &Mark| {
            all([by, agents, data, home, "", ""], mark)
        };
        let nobodys = Said::Ours(Vec::new());
        // An agent's, a terminal's, and those of an agent whose server is
        // from before it said so.
        assert_eq!(says([ours, ours, "", "/me"], &app), nobodys);
        assert_eq!(says([ours, "", "", "/me"], &app), nobodys);
        assert_eq!(says(["", ours, "", "/me"], &app), nobodys);
        // Another copy's, its terminal's when an agent of this one opened
        // it, and that copy itself.
        assert_eq!(says([theirs, theirs, "/copy", "/me"], &app), Said::Theirs);
        assert_eq!(says([theirs, ours, "", "/me"], &app), Said::Theirs);
        assert_eq!(says([ours, ours, "/copy", "/me"], &app), Said::Theirs);
        // Somebody else's, and one that was given only a few variables, as
        // Git Bash does with its own programs.
        assert_eq!(says(["", "", "", "/me"], &app), Said::Theirs);
        assert_eq!(says([""; 4], &app), Said::Unknown);
        let mut copys = mark(Some("/copy"));
        copys.record = theirs.into();
        assert_eq!(says([theirs, ours, "/copy", "/me"], &copys), nobodys);
        assert_eq!(says([ours, ours, "", "/me"], &copy), Said::Theirs);
        let others = Launch {
            this_users: Some(false),
            arguments: Vec::new(),
            values: [const { None }; 6],
        };
        assert_eq!(started(others, &app), Said::Theirs);
        // The conversation, then the terminal, that started it.
        let marks = |marks: [&str; 2]| Said::Ours(marks.map(str::to_owned).into());
        let both = all([ours, "", "", "/me", "/talk.jsonl", "7-1"], &app);
        assert_eq!(both, marks(["/talk.jsonl", "7-1"]));
    }

    /// Whose the processes of the next test are, and what the first of them
    /// says before the pid of the other.
    const ROLE: &str = "GENTLE_METER_TEST_ROLE";
    const LEFT: &str = "left running: ";

    /// Not a test by itself: what the next one runs. One starts the other
    /// and ends; the other goes on until the test closes its input.
    #[test]
    fn runs_for_the_next_test() {
        let Some(role) = std::env::var_os(ROLE) else {
            return;
        };
        if role == "last" {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            return;
        }
        let mut last = as_role("last");
        let last = last.stdout(std::process::Stdio::null()).spawn();
        println!("{LEFT}{}", last.unwrap().id());
    }

    fn as_role(role: &str) -> std::process::Command {
        let name = concat!(module_path!(), "::runs_for_the_next_test");
        let name = name.split_once("::").unwrap().1;
        let mut command = pi_rpc::command(std::env::current_exe().unwrap());
        command.args(["--exact", name, "--nocapture"]);
        command.env(ROLE, role);
        command
    }

    /// The real system: a process whose parent ended, as a script leaves
    /// one, is this app's by what it was given, of the terminal it names,
    /// and nobody else's.
    #[test]
    fn a_process_left_by_its_parent_is_found() {
        use std::io::{BufRead as _, BufReader};
        use std::process::Stdio;

        let dir = crate::TestDir::new();
        let record = dir.0.join("instance.json");
        let mut first = as_role("first")
            .env(instance::STARTED_BY_ENV, &record)
            .env(instance::TERMINAL_ENV, "the terminal")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = first.stdin.take();
        let said = BufReader::new(first.stdout.take().unwrap());
        // Not read to its end: on Windows the one it leaves holds it too.
        let mut said = said.lines().map_while(Result::ok);
        let left = said.find_map(|line| {
            let (_, pid) = line.split_once(LEFT)?;
            pid.trim().parse::<u32>().ok()
        });
        first.wait().unwrap();
        let left = left.expect("the process it left");

        let mark = |record: PathBuf| {
            Some(Mark {
                record,
                data: std::env::var_os(data_dir::OVERRIDE),
            })
        };
        let roots = Roots {
            app: std::process::id(),
            known: vec![Known {
                pid: None,
                mark: Some("the terminal".into()),
            }],
            ..Roots::default()
        };
        let mut local = Local {
            mark: mark(record),
            ..Local::default()
        };
        let table = local.processes();
        let its = table.iter().find(|process| process.pid == left);
        let its = its.expect("it goes on").clone();
        let its_row = |local: &Local, meter: &mut Meter| {
            local.ask(&table, &roots, meter);
            let reading = meter.read(&table, &roots, 1);
            let mut rows = reading.rows.into_iter();
            rows.find(|row| row.owner == Owner::Known(0))
        };
        let mut meter = Meter::default();
        let counted = its_row(&local, &mut meter);
        // Asked once: the next reading has it.
        let asked = meter.asked.len();
        let again = its_row(&local, &mut meter);
        let known = meter.asked.len();
        local.mark = mark(dir.0.join("copy"));
        let copys = its_row(&local, &mut Meter::default());
        drop(input);

        assert_ne!(its.parent, Some(roots.app));
        // With what it has of its own: Windows gives a console program another
        // process, for its window.
        let its_own: Vec<_> = table
            .iter()
            .filter(|process| process.pid == left || process.parent == Some(left))
            .collect();
        let memory: u64 = its_own.iter().map(|process| process.rss).sum();
        let counted = counted.expect("its terminal's").memory;
        assert_eq!(counted, memory, "{its_own:?}");
        assert!(again.is_some());
        assert!(asked > 0 && known == asked);
        assert!(copys.is_none(), "another copy's");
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
        let mut sampler = Sampler::new(Source::default());
        let known = Known {
            pid: Some(child.id()),
            mark: None,
        };
        let first = sampler.sample(vec![known.clone()], false);
        let second = sampler.sample(vec![known], false);
        let _ = child.kill();
        let _ = child.wait();
        assert!(!first.cpu_known && second.cpu_known);
        assert!(first.computer.cores > 0 && first.computer.memory > 1 << 30);
        // The computer's, never fewer than this process may use.
        let mut full = ProcessTable::new();
        full.refresh();
        let allowed = std::thread::available_parallelism().unwrap().get();
        assert!(full.cores().is_none_or(|cores| cores >= allowed));
        // macOS doesn't count them there, and allows them all.
        assert!(full.cores().is_some() || cfg!(target_os = "macos"));
        let row = |owner| second.reading.rows.iter().find(|row| row.owner == owner);
        let own = row(Owner::App).expect("this process");
        let named = row(Owner::Known(0)).expect("its child");
        assert!(own.memory > 1 << 20, "{own:?}");
        assert!(named.memory > 0 && named.memory < own.memory, "{named:?}");
        // All of them can add up to more than there is, with some of it kept
        // on the disk.
        assert!(second.reading.memory >= own.memory + named.memory);

        // Windows doesn't write that name the same everywhere.
        let launch = processes::launch(std::process::id(), ["PATH"]).unwrap();
        assert!(launch.this_users == Some(true) && !launch.arguments.is_empty());
        assert!(launch.values[0].is_some() || cfg!(windows));
        // Process 1 is the system's: another user's.
        #[cfg(unix)]
        // SAFETY: it only says who runs this.
        if unsafe { libc::geteuid() } != 0 {
            let first = processes::launch(1, ["PATH"]);
            assert!(first.is_none_or(|first| first.this_users != Some(true)));
        }
    }

    /// The real system: between two readings, a process that works counts for
    /// about the CPU time the system says it used in its whole life.
    #[cfg(unix)]
    #[test]
    #[expect(clippy::zombie_processes, reason = "`wait4` waits for it")]
    fn the_cpu_of_a_process_that_works_is_what_it_used() {
        // It ends by itself, should the test end before.
        let mut child = pi_rpc::command("/bin/sh")
            .args(["-c", "ulimit -t 20; while :; do :; done"])
            .spawn()
            .unwrap();
        let born = Instant::now();
        let mut sampler = Sampler::new(Source::default());
        let mut read = || {
            let pid = Some(child.id());
            sampler.sample(vec![Known { pid, mark: None }], false)
        };
        read();
        std::thread::sleep(Duration::from_secs(2));
        let second = read();
        let life = born.elapsed();
        let _ = child.kill();
        let mut status = 0;
        let mut used = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: a child of this test nobody has waited for; it fills both in.
        let used = unsafe {
            libc::wait4(child.id() as i32, &mut status, 0, used.as_mut_ptr());
            used.assume_init()
        };
        let seconds = |time: libc::timeval| time.tv_sec as f32 + time.tv_usec as f32 / 1e6;
        let used = seconds(used.ru_utime) + seconds(used.ru_stime);
        let expected = used / life.as_secs_f32() * 100.;

        let mut rows = second.reading.rows.iter();
        let its = rows.find(|row| row.owner == Owner::Known(0));
        let its = its.expect("its row").cpu * second.computer.cores as f32;
        assert!(expected > 0.);
        // Of one core; a busy computer doesn't give it the same all along.
        assert!((its - expected).abs() < 30., "{its}, used {expected}");
    }
}
