//! The web servers of this machine's projects ([`servers`]): its TCP
//! listeners the gateway reaches on loopback, whose process works in a
//! project of a session, and that answer HTTP. `lsof` and `ps` say it on
//! macOS and other Unix systems, `/proc` on Linux.
//!
//! - A project is the repository a session's folder is in, else that folder
//!   ([`project_root`]); never the home folder nor one that holds it. A
//!   process whose folder can't be read is in none.
//! - Whether a port answers HTTP is asked with one request, which its HTTP
//!   layer refuses before any app sees it ([`classifying`]), and only on a
//!   port the gateway opens. No page is ever asked for: one that doesn't
//!   answer that request isn't listed.
//! - Engram's server, the memory, isn't asked nor listed ([`is_engram`]).
//! - A command line can hold secrets: only a program's or a script's name
//!   leaves this file ([`short_command`]), and nothing of it is logged.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::pages_found::{Found, Page};

/// How long telling whether a port speaks HTTP may take in all: to
/// connect, ask, and get the start of its answer.
const CLASSIFY_DEADLINE: Duration = Duration::from_secs(2);
/// The most ports told apart at once.
const PROBES_AT_ONCE: usize = 16;

/// How long listing this machine's ports may take.
#[cfg_attr(target_os = "linux", allow(dead_code))]
const LIST_DEADLINE: Duration = Duration::from_secs(10);

/// How long the folders asked at once ([`Folders`]) may take.
const FOLDERS_DEADLINE: Duration = Duration::from_secs(2);
/// The most folders asked at once.
const FOLDERS_AT_ONCE: usize = 16;
/// The most folders that may be left unanswered: with so many, no other is
/// asked until one answers.
const FOLDERS_STUCK: usize = 64;
/// Why pages may be missing when a folder doesn't answer.
const FOLDER_LATE: &str = "a folder here doesn't answer (on a network mount that is gone, say), \
                           so the pages of its project may be missing";

/// The folders being asked, by every search.
static FOLDERS: Folders = Folders(Mutex::new(BTreeMap::new()));

/// The locale `lsof` and `ps` run in, over any the server has (one started
/// by launchd has none): in another they escape names that aren't ASCII.
#[cfg(not(target_os = "linux"))]
const UTF8: (&str, &str) = ("LC_ALL", "en_US.UTF-8");

/// A TCP listener of this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listener {
    /// What it is bound to; unspecified for every address.
    address: IpAddr,
    port: u16,
    pid: Option<u32>,
    process: Option<String>,
}

/// The web servers of the projects in session folders `folders`, by port,
/// on ports the gateway `opens`: no other is asked anything. `home` is this
/// account's home folder. Why they couldn't be read, or some may be missing.
pub fn servers(folders: Vec<PathBuf>, home: &Path, opens: impl Fn(u16) -> bool) -> Found {
    let (roots, mut late) = project_roots(folders, home);
    let pages = if roots.is_empty() {
        Ok(Vec::new())
    } else {
        servers_in(roots, opens, &mut late)
    };
    match pages {
        Ok(pages) => Found { pages, why: None },
        Err(why) => Found::none(why),
    }
    .and_why(late.then_some(FOLDER_LATE))
}

/// [`servers`] of the projects `roots`; `late` once a folder didn't answer.
fn servers_in(
    roots: Vec<PathBuf>,
    opens: impl Fn(u16) -> bool,
    late: &mut bool,
) -> Result<Vec<Page>, String> {
    let mut found = candidates(listeners()?);
    let cwds = process_cwds(&pids_of(&found))?;
    let (in_projects, some_late) =
        FOLDERS.ask(cwds.values().cloned(), FOLDERS_DEADLINE, move |cwd| {
            project_of(cwd, &roots)
        });
    *late |= some_late;
    let places: HashMap<u32, &Place> = cwds
        .iter()
        .filter_map(|(pid, cwd)| Some((*pid, in_projects.get(cwd)?)))
        .collect();
    found.retain(|found| found.pid.is_some_and(|pid| places.contains_key(&pid)));
    found.retain(|found| opens(found.port));
    let lines = command_lines(&pids_of(&found));
    let args = |found: &Listener| {
        let line = found.pid.and_then(|pid| lines.get(&pid));
        line.map_or(&[][..], Vec::as_slice)
    };
    found.retain(|found| !is_engram(found.process.as_deref(), args(found)));
    let pages = http_servers(found).into_iter().filter_map(|found| {
        let (folder, root) = places.get(&found.pid?)?;
        Some(Page {
            project: project_name(folder, root),
            command: short_command(args(&found), found.process.as_deref()),
            port: found.port,
        })
    });
    Ok(pages.collect())
}

/// Asks folders things that may never be answered (one on a network mount
/// that is gone), each on a thread of its own: those still being asked, none
/// of which is asked again meanwhile, [`FOLDERS_STUCK`] at most.
struct Folders(Mutex<BTreeMap<PathBuf, Asked>>);

/// How a folder is being asked.
struct Asked {
    since: Instant,
    /// Dropped with it: who waits to ask it, or another, is told so.
    waiting: Vec<mpsc::Sender<()>>,
}

impl Folders {
    /// What `ask` says of each of `folders` that has an answer,
    /// [`FOLDERS_AT_ONCE`] of them within `deadline`, once those another
    /// search asks are free ([`Self::begin`]), and whether one gave none in
    /// time.
    fn ask<T: Send + 'static>(
        &'static self,
        folders: impl IntoIterator<Item = PathBuf>,
        deadline: Duration,
        ask: impl Fn(&Path) -> Option<T> + Send + Sync + 'static,
    ) -> (HashMap<PathBuf, T>, bool) {
        let folders: Vec<PathBuf> = BTreeSet::from_iter(folders).into_iter().collect();
        let ask = Arc::new(ask);
        let (mut answers, mut late) = (HashMap::new(), false);
        for folders in folders.chunks(FOLDERS_AT_ONCE) {
            let (tell, told) = mpsc::channel();
            for folder in folders {
                let Some(asking) = self.begin(folder, deadline) else {
                    late = true;
                    continue;
                };
                let (ask, tell) = (ask.clone(), tell.clone());
                // Not started, it is asked no more, and gives no answer.
                late |= std::thread::Builder::new()
                    .name("find-pages-folder".into())
                    .spawn(move || {
                        let answer = ask(&asking.1);
                        let folder = asking.1.clone();
                        drop(asking);
                        let _ = tell.send((folder, answer));
                    })
                    .is_err();
            }
            drop(tell);
            let until = Instant::now() + deadline;
            loop {
                match told.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok((folder, Some(answer))) => {
                        answers.insert(folder, answer);
                    }
                    Ok((_, None)) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        late = true;
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        (answers, late)
    }

    /// Begin asking `folder`, once no other search asks it: what that one
    /// hears may be another thing. None when it has had its `deadline` to
    /// answer that one, or so many haven't answered that no other is asked.
    fn begin(&'static self, folder: &Path, deadline: Duration) -> Option<Asking> {
        loop {
            let (free, left) = {
                let mut asked = self.0.lock().unwrap();
                let before = if asked.len() < FOLDERS_STUCK || asked.contains_key(folder) {
                    asked.get_mut(folder)
                } else {
                    // Any may still answer: the last asked has the longest.
                    asked.values_mut().max_by_key(|one| one.since)
                };
                let Some(before) = before else {
                    let (since, waiting) = (Instant::now(), Vec::new());
                    asked.insert(folder.to_path_buf(), Asked { since, waiting });
                    return Some(Asking(self, folder.to_path_buf()));
                };
                let left = deadline.saturating_sub(before.since.elapsed());
                if left.is_zero() {
                    return None;
                }
                let (tell, free) = mpsc::channel();
                before.waiting.push(tell);
                (free, left)
            };
            // Free or late, seen on looking again.
            let _ = free.recv_timeout(left);
        }
    }
}

/// A folder being asked, until dropped.
struct Asking(&'static Folders, PathBuf);

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(&self.1);
    }
}

/// Of `found`, the listeners the gateway reaches, one per port, by port:
/// the one it reaches there ([`reached_first`]), as it is (its process, or
/// none known), the first listed of those alike.
fn candidates(found: Vec<Listener>) -> Vec<Listener> {
    use std::collections::btree_map::Entry;
    let mut by_port: BTreeMap<u16, Listener> = Default::default();
    for listener in found {
        if reached_first(listener.address).is_none() {
            continue;
        }
        match by_port.entry(listener.port) {
            Entry::Vacant(entry) => {
                entry.insert(listener);
            }
            Entry::Occupied(mut entry) => {
                if reached_first(listener.address) < reached_first(entry.get().address) {
                    entry.insert(listener);
                }
            }
        }
    }
    by_port.into_values().collect()
}

/// In which order the gateway reaches the listeners of one port bound to
/// `address`, as it dials 127.0.0.1, then ::1 (`gateway::connect`):
/// one on 127.0.0.1, on every IPv4 address, on every address, on ::1; none
/// on any other, another loopback one (127.0.0.2) included: it never does.
fn reached_first(address: IpAddr) -> Option<u8> {
    match address.to_canonical() {
        IpAddr::V4(v4) if v4 == Ipv4Addr::LOCALHOST => Some(0),
        IpAddr::V4(v4) if v4.is_unspecified() => Some(1),
        IpAddr::V6(v6) if v6.is_unspecified() => Some(2),
        IpAddr::V6(v6) if v6 == Ipv6Addr::LOCALHOST => Some(3),
        _ => None,
    }
}

/// Where `listener` is asked: at its own address; on every address, at
/// loopback's as the gateway reaches it (127.0.0.1, then ::1).
fn addresses(listener: &Listener) -> Vec<SocketAddr> {
    let port = listener.port;
    match listener.address.to_canonical() {
        address if address.is_unspecified() => vec![
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ],
        address => vec![SocketAddr::new(address, port)],
    }
}

/// Where a process works: its folder and its project, resolved.
type Place = (PathBuf, PathBuf);

/// The projects of session folders `folders` ([`project_root`]), once each,
/// with `home` kept out; whether a folder didn't answer in time.
fn project_roots(folders: Vec<PathBuf>, home: &Path) -> (Vec<PathBuf>, bool) {
    let home = dunce::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let (roots, late) = FOLDERS.ask(folders, FOLDERS_DEADLINE, move |folder| {
        project_root(folder, &home)
    });
    let roots: BTreeSet<PathBuf> = roots.into_values().collect();
    (roots.into_iter().collect(), late)
}

/// The project of session folder `folder`: the nearest folder, from it up,
/// holding `.git` (a repository's, or a worktree's file), else the folder
/// itself; resolved (its links followed). Never `home` (resolved) nor a
/// folder that holds it, whose repository (of dotfiles, say) is no project.
/// None when it isn't an absolute path to another folder that resolves.
fn project_root(folder: &Path, home: &Path) -> Option<PathBuf> {
    if !folder.is_absolute() {
        return None;
    }
    let folder = dunce::canonicalize(folder)
        .ok()
        .filter(|dir| dir.is_dir() && !home.starts_with(dir))?;
    let root = folder
        .ancestors()
        .take_while(|dir| !home.starts_with(dir))
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(&folder);
    Some(root.to_path_buf())
}

/// Folder `dir`, resolved, and the nearest of `roots` (resolved) it is or is
/// below, whole components only: `/a/app/web` is in `/a/app`, `/a/application`
/// isn't. None for one that is in none, or doesn't resolve.
fn project_of(dir: &Path, roots: &[PathBuf]) -> Option<Place> {
    let dir = dunce::canonicalize(dir).ok()?;
    let root = roots
        .iter()
        .filter(|root| dir.starts_with(root))
        .max_by_key(|root| root.components().count())?
        .clone();
    Some((dir, root))
}

/// Whether a server is Engram's, the memory: its own program is `engram`
/// (`engram.exe`), by its file's name, as its process's name `process`
/// says, else its command line's first word. A project, a folder or an
/// argument named engram isn't.
fn is_engram(process: Option<&str>, args: &[String]) -> bool {
    process
        .or(args.first().map(String::as_str))
        .is_some_and(|program| program_name(program).eq_ignore_ascii_case("engram"))
}

/// The interpreters whose script tells a server apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interpreter {
    Node,
    Bun,
    Deno,
    Python,
}

impl Interpreter {
    /// Whether option `word` of this interpreter's (or of its `run`) takes
    /// the word after it as its value (`node -r dotenv/config`, `deno serve
    /// --port 8000`), not one written `--option=value`. None when that isn't
    /// known, or its value, after its `=` too, is any text, whose spaces
    /// `ps` doesn't tell from those between words: no word after it is surely
    /// the script.
    fn takes_value(self, word: &str) -> Option<bool> {
        // Its short options come together, the last with its value or not.
        if self == Self::Python && !word.starts_with("--") {
            let letters = word[1..].trim_start_matches(|c| "bBdEhiIOPqRsSuvVx?".contains(c));
            return match letters {
                "" => Some(false),
                "W" | "X" => Some(true),
                _ => letters.starts_with(['W', 'X']).then_some(false),
            };
        }
        if let Some((option, value)) = word.split_once('=') {
            return is_whole(option, value).then_some(false);
        }
        let (values, flags): (&[&str], &[&str]) = match self {
            Self::Node => (
                &[
                    "-r",
                    "--require",
                    "--import",
                    "--loader",
                    "--experimental-loader",
                    "-C",
                    "--conditions",
                    "--env-file",
                    "--env-file-if-exists",
                    "--input-type",
                    "--inspect-port",
                    "--debug-port",
                    "--watch-path",
                    "--redirect-warnings",
                    "--disable-warning",
                    "--diagnostic-dir",
                    "--report-dir",
                    "--icu-data-dir",
                    "--openssl-config",
                ],
                &[
                    "--inspect",
                    "--inspect-brk",
                    "--inspect-wait",
                    "--watch",
                    "--enable-source-maps",
                    "--trace-warnings",
                    "--trace-deprecation",
                    "--trace-uncaught",
                    "--pending-deprecation",
                    "--throw-deprecation",
                    "--preserve-symlinks",
                    "--preserve-symlinks-main",
                    "--experimental-strip-types",
                    "--experimental-transform-types",
                    "--expose-gc",
                    "--use-system-ca",
                ],
            ),
            Self::Bun => (
                &[
                    "-r",
                    "--preload",
                    "--cwd",
                    "--env-file",
                    "--tsconfig-override",
                    "-l",
                    "--loader",
                    "--main-fields",
                    "--extension-order",
                    "--jsx-factory",
                    "--jsx-fragment",
                    "--jsx-import-source",
                    "--jsx-runtime",
                    "--conditions",
                    "--port",
                    "-F",
                    "--filter",
                    "--shell",
                ],
                &[
                    "-b",
                    "--bun",
                    "--watch",
                    "--hot",
                    "--smol",
                    "--silent",
                    "--if-present",
                    "--inspect",
                    "--inspect-brk",
                    "--inspect-wait",
                ],
            ),
            Self::Deno => (
                &[
                    "-c",
                    "--config",
                    "--import-map",
                    "--cert",
                    "--location",
                    "--seed",
                    "-L",
                    "--log-level",
                    "--ext",
                    "--port",
                    "--host",
                ],
                &[
                    "-A",
                    "-q",
                    "--quiet",
                    "--check",
                    "--watch",
                    "--watch-hmr",
                    "--cached-only",
                    "--frozen",
                    "--inspect",
                    "--inspect-brk",
                    "--inspect-wait",
                    "--parallel",
                ],
            ),
            Self::Python => (&["--check-hash-based-pycs"], &[]),
        };
        if values.contains(&word) {
            return Some(true);
        }
        // Permissions take theirs with `=` only.
        let permission = self == Self::Deno
            && ["--allow-", "--deny-"]
                .iter()
                .any(|kind| word.starts_with(kind));
        let alone =
            word == "--" || word.starts_with("--no-") || permission || flags.contains(&word);
        alone.then_some(false)
    }

    /// Whether option `word` gives this interpreter the code to run, so no
    /// script's name follows, only code or its arguments (`node -e`,
    /// `--eval=…`, `python -uc`, `-` for its input).
    fn runs_inline(self, word: &str) -> bool {
        let option = word.split('=').next().unwrap_or(word);
        word == "-"
            || match self {
                Self::Node | Self::Bun => {
                    matches!(option, "-e" | "--eval" | "-p" | "--print" | "-pe")
                }
                Self::Deno => false,
                // Its short options come together, `-m`'s module too.
                Self::Python => {
                    !word.starts_with("--")
                        && word
                            .chars()
                            .take_while(|letter| !"WX".contains(*letter))
                            .any(|letter| "cm".contains(letter))
                }
            }
    }

    /// The interpreter program `name` is (`node`, `python3.12`…), if any.
    fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "node" | "nodejs" => Some(Self::Node),
            "bun" => Some(Self::Bun),
            "deno" => Some(Self::Deno),
            _ => name
                .strip_prefix("python")
                .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
                .then_some(Self::Python),
        }
    }
}

/// Whether `value`, up to the first space of what follows `option=`, is all of
/// it: numbers, addresses or a package's name have none, any other may.
fn is_whole(option: &str, value: &str) -> bool {
    match option {
        "--max-old-space-size"
        | "--inspect"
        | "--inspect-brk"
        | "--inspect-wait"
        | "--inspect-port"
        | "--port"
        | "--allow-net" => true,
        // A path or a URL of a script instead may.
        "--require" | "--import" => !value.starts_with(['.', '/']) && !value.contains(':'),
        _ => false,
    }
}

/// A program's name from how a command line names it: its file's, without
/// `.exe`.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    match name.len().checked_sub(4) {
        Some(at) if name.is_char_boundary(at) && name[at..].eq_ignore_ascii_case(".exe") => {
            name[..at].to_string()
        }
        _ => name.to_string(),
    }
}

/// The longest command, in characters.
const COMMAND_CHARS: usize = 80;

/// What a server's process runs, by its name alone, from its command line
/// `args` and its process's name `process`: an interpreter's script or
/// module (`vite`, `next`, `http.server`), else its program (`hugo`;
/// `next-server`, when it renamed itself), else `process`. Never an argument
/// nor code, which can hold secrets: what doesn't read as a file's name
/// ([`is_name`]) is passed over.
fn short_command(args: &[String], process: Option<&str>) -> Option<String> {
    // Renamed, on Linux: one argument, its title.
    let words = match args {
        [title] => words_of(title),
        args => args.to_vec(),
    };
    let program = words.first().map(|word| program_name(word));
    let script = program
        .as_deref()
        .and_then(Interpreter::of)
        .and_then(|interpreter| script(interpreter, &words[1..]));
    [script, program, process.map(program_name)]
        .into_iter()
        .flatten()
        .find(|name| is_name(name))
        .map(|name| name.chars().take(COMMAND_CHARS).collect())
}

/// Whether `name` reads as a program's or a script's file name: not a URL's
/// query, an assignment or a piece of code.
fn is_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "._-+ ".contains(c))
}

/// The script `interpreter` runs from `rest`, its arguments: past the
/// interpreter's options, with the value of each that takes one
/// ([`Interpreter::takes_value`]), and its subcommand (`bun run`, `deno
/// run`); a Python module (`-m http.server`). None when it runs code given
/// inline, or past an option that may take the next word or not: that word
/// could be a value.
fn script(interpreter: Interpreter, rest: &[String]) -> Option<String> {
    let mut words = rest.iter().map(String::as_str);
    let mut subcommand = matches!(interpreter, Interpreter::Bun | Interpreter::Deno);
    loop {
        let word = words.next()?;
        if interpreter == Interpreter::Python && word == "-m" {
            return words.next().map(str::to_string);
        }
        if word.starts_with('-') {
            if interpreter.runs_inline(word) {
                return None;
            }
            if interpreter.takes_value(word)? {
                words.next()?;
            }
            continue;
        }
        if std::mem::take(&mut subcommand)
            && matches!(word, "run" | "x" | "serve" | "task" | "start")
        {
            continue;
        }
        return Some(program_name(word));
    }
}

/// The most of a `package.json` read for its name.
const PACKAGE_WITHIN: u64 = 1024 * 1024;
/// The longest project name, in characters.
const NAME_CHARS: usize = 200;

/// The project of a server working in `folder`, of project `root` (both
/// resolved), by name: the `name` of the nearest `package.json` that has
/// one, from `folder` up to `root`; else `root`'s own, never its path.
fn project_name(folder: &Path, root: &Path) -> String {
    folder
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .find_map(|dir| package_name(&dir.join("package.json")))
        .unwrap_or_else(|| {
            let name = root.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        })
}

/// The `name` of the `package.json` at `file`, trimmed; none when it has
/// none, or isn't a file of JSON within [`PACKAGE_WITHIN`] bytes.
fn package_name(file: &Path) -> Option<String> {
    // Opening a pipe would wait for its writer.
    if !file.is_file() {
        return None;
    }
    let mut text = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(PACKAGE_WITHIN)
        .read_to_end(&mut text)
        .ok()?;
    let package = serde_json::from_slice::<Value>(&text).ok()?;
    let name = package["name"].as_str()?.trim();
    (!name.is_empty()).then(|| name.chars().take(NAME_CHARS).collect())
}

/// Of `candidates`, those that answer HTTP ([`is_http`]), as listed.
fn http_servers(candidates: Vec<Listener>) -> Vec<Listener> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let told = Mutex::new(vec![false; candidates.len()]);
    std::thread::scope(|scope| {
        for _ in 0..PROBES_AT_ONCE.min(candidates.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let Some(listener) = candidates.get(at) else {
                        return;
                    };
                    let http = is_http(listener);
                    told.lock().unwrap()[at] = http;
                }
            });
        }
    });
    let told = told.into_inner().unwrap();
    candidates
        .into_iter()
        .zip(told)
        .filter_map(|(listener, http)| http.then_some(listener))
        .collect()
}

/// The request that tells whether loopback `port` speaks HTTP: its request
/// line has a word too many, which every HTTP server's own parser refuses
/// with 400 before its app sees it (Node's, so Vite's and Next's, Python's
/// `http.server`, Go's `net/http`, Ruby's WEBrick); JDK's `HttpServer` takes
/// that line, but not the `Content-Length` that follows. It names itself.
fn classifying(port: u16) -> String {
    format!(
        "GET / x HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: gentle-shell-server\r\n\
         Content-Length: x\r\n\r\n"
    )
}

/// Whether `listener` speaks HTTP, asked at its [`addresses`]: it answers
/// [`classifying`] with HTTP within [`CLASSIFY_DEADLINE`]. It is asked
/// nothing else.
fn is_http(listener: &Listener) -> bool {
    let deadline = Instant::now() + CLASSIFY_DEADLINE;
    let Some(mut stream) = connect(&addresses(listener), deadline) else {
        return false;
    };
    if stream
        .write_all(classifying(listener.port).as_bytes())
        .is_err()
    {
        return false;
    }
    let (mut answer, mut chunk) = (Vec::new(), [0u8; 16]);
    loop {
        if let Some(http) = speaks_http(&answer) {
            return http;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        // No time left is an error here.
        if stream.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(read) => answer.extend_from_slice(&chunk[..read]),
        }
    }
}

/// Whether what a port answered so far says it speaks HTTP: it starts with
/// `HTTP/`; none while it could still.
fn speaks_http(answer: &[u8]) -> Option<bool> {
    let start = &answer[..answer.len().min(b"HTTP/".len())];
    if !b"HTTP/".starts_with(start) {
        return Some(false);
    }
    (start.len() == b"HTTP/".len()).then_some(true)
}

/// A stream to the first of `addresses` that takes it, connected and its
/// writes timed by `deadline`.
fn connect(addresses: &[SocketAddr], deadline: Instant) -> Option<TcpStream> {
    addresses.iter().find_map(|address| {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())?;
        let stream = TcpStream::connect_timeout(address, left).ok()?;
        stream.set_write_timeout(Some(left)).ok()?;
        Some(stream)
    })
}

/// This machine's TCP listeners: `lsof`.
#[cfg(not(target_os = "linux"))]
fn listeners() -> Result<Vec<Listener>, String> {
    let program = pi_rpc::find_program("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let mut command = pi_rpc::command(&program);
    command
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pctn"])
        .env(UTF8.0, UTF8.1)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when nothing listens: what it printed says.
    let (_, out) = pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .ok_or_else(|| "lsof could not list this machine's ports".to_string())?;
    Ok(parse_lsof(&out))
}

/// This machine's TCP listeners: `/proc/net/tcp` and `tcp6`.
#[cfg(target_os = "linux")]
fn listeners() -> Result<Vec<Listener>, String> {
    proc_listeners(Path::new("/proc"))
}

/// The listeners `lsof -nP -iTCP -sTCP:LISTEN -F pctn` prints: `p<pid>` and
/// `c<command>` for a process, then `t<family>` and `n<address>:<port>` per
/// listener, its address `*` for every one of that family.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_lsof(out: &str) -> Vec<Listener> {
    let (mut pid, mut process) = (None, None);
    let mut every = Ipv4Addr::UNSPECIFIED.into();
    let mut found = Vec::new();
    for line in out.lines() {
        let Some(field) = line.chars().next() else {
            continue;
        };
        let value = &line[field.len_utf8()..];
        match field {
            'p' => {
                pid = value.parse().ok();
                process = None;
            }
            'c' => process = Some(value.to_string()).filter(|name| !name.is_empty()),
            't' => {
                every = match value {
                    "IPv6" => Ipv6Addr::UNSPECIFIED.into(),
                    _ => Ipv4Addr::UNSPECIFIED.into(),
                }
            }
            'n' => {
                let Some((host, port)) = value.rsplit_once(':') else {
                    continue;
                };
                let address = match host {
                    "*" => Some(every),
                    host => host
                        .strip_prefix('[')
                        .and_then(|host| host.strip_suffix(']'))
                        .unwrap_or(host)
                        .parse()
                        .ok(),
                };
                if let (Some(address), Ok(port)) = (address, port.parse()) {
                    found.push(Listener {
                        address,
                        port,
                        pid,
                        process: process.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    found
}

/// The listeners in `proc`'s `net/tcp` and `net/tcp6`, with the process
/// that holds each when it can be read.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_listeners(proc: &Path) -> Result<Vec<Listener>, String> {
    let mut found = Vec::new();
    let mut read = false;
    for file in ["net/tcp", "net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(proc.join(file)) {
            read = true;
            found.extend(parse_proc_net_tcp(&text));
        }
    }
    if !read {
        return Err("could not read this machine's ports in /proc/net/tcp".into());
    }
    let inodes = found.iter().map(|(_, inode)| *inode).collect();
    let owners = socket_owners(proc, &inodes);
    Ok(found
        .into_iter()
        .map(|(socket, inode)| {
            let pid = owners.get(&inode).copied();
            let process = pid
                .and_then(|pid| {
                    std::fs::read_to_string(proc.join(pid.to_string()).join("comm")).ok()
                })
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty());
            Listener {
                address: socket.ip(),
                port: socket.port(),
                pid,
                process,
            }
        })
        .collect())
}

/// The listening sockets (state `0A`) of a `/proc/net/tcp` or `tcp6` table,
/// with their inodes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_net_tcp(text: &str) -> Vec<(SocketAddr, u64)> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) != Some(&"0A") {
                return None;
            }
            let (address, port) = fields.get(1)?.split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            let inode = fields.get(9)?.parse::<u64>().ok()?;
            Some((SocketAddr::new(proc_address(address)?, port), inode))
        })
        .collect()
}

/// An address as `/proc/net/tcp` prints it: 32-bit words in hex, each in
/// the machine's byte order.
fn proc_address(hex: &str) -> Option<IpAddr> {
    if !hex.is_ascii() {
        return None;
    }
    let mut bytes = Vec::with_capacity(16);
    for word in hex.as_bytes().chunks(8) {
        let word = std::str::from_utf8(word).ok()?;
        if word.len() != 8 {
            return None;
        }
        bytes.extend(u32::from_str_radix(word, 16).ok()?.to_ne_bytes());
    }
    match bytes.len() {
        4 => Some(IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?)),
        16 => Some(IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?)),
        _ => None,
    }
}

/// Which process holds each socket of `inodes`, from `proc`'s
/// `<pid>/fd/*` links (`socket:[<inode>]`); those it can't read are left
/// out.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn socket_owners(proc: &Path, inodes: &HashSet<u64>) -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    let Ok(processes) = std::fs::read_dir(proc) else {
        return owners;
    };
    for process in processes.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|pid| pid.parse().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let inode = link
                .to_str()
                .and_then(|link| link.strip_prefix("socket:["))
                .and_then(|link| link.strip_suffix(']'))
                .and_then(|inode| inode.parse::<u64>().ok());
            if let Some(inode) = inode.filter(|inode| inodes.contains(inode)) {
                owners.entry(inode).or_insert(pid);
            }
        }
        if owners.len() == inodes.len() {
            break;
        }
    }
    owners
}

/// The folders processes `pids` work in: one `lsof` for them all. Those
/// it can't read (gone, another user's) are left out; why none could be,
/// when `lsof` didn't run or didn't end within [`LIST_DEADLINE`].
#[cfg(not(target_os = "linux"))]
fn process_cwds(pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    if pids.is_empty() {
        return Ok(HashMap::new());
    }
    let program = pi_rpc::find_program("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = pi_rpc::command(&program);
    command
        .args(["-a", "-p", &list, "-d", "cwd", "-Fpn"])
        .env(UTF8.0, UTF8.1)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when one of them can't be read: what it printed says.
    pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .map(|(_, out)| parse_lsof_cwd(&out))
        .ok_or_else(|| "lsof could not say which folder each server works in".to_string())
}

/// The folders processes `pids` work in: `/proc/<pid>/cwd`. Those it
/// can't read (gone, another user's, deleted) are left out.
#[cfg(target_os = "linux")]
fn process_cwds(pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    Ok(pids
        .iter()
        .filter_map(|pid| Some((*pid, pi_rpc::process_cwd(*pid)?)))
        .collect())
}

/// The folders `lsof -a -p <pids> -d cwd -Fpn` prints: `p<pid>`, then
/// `fcwd` and `n<folder>`, per process; only absolute folders.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_lsof_cwd(out: &str) -> HashMap<u32, PathBuf> {
    let mut pid = None;
    let mut cwds = HashMap::new();
    for line in out.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse::<u32>().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid)
            && Path::new(path).is_absolute()
        {
            cwds.entry(pid).or_insert_with(|| PathBuf::from(path));
        }
    }
    cwds
}

/// The command lines of processes `pids`, their words: one `ps` for them
/// all. Those it can't read (gone) are left out.
#[cfg(not(target_os = "linux"))]
fn command_lines(pids: &[u32]) -> HashMap<u32, Vec<String>> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let program = pi_rpc::find_program("ps").unwrap_or_else(|| PathBuf::from("/bin/ps"));
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = pi_rpc::command(&program);
    // `-ww`: whole lines, whatever `COLUMNS` says.
    command
        .args(["-ww", "-o", "pid=,command=", "-p", &list])
        .env(UTF8.0, UTF8.1)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when one of them is gone: what it printed says.
    pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .map(|(_, out)| parse_ps(&out))
        .unwrap_or_default()
}

/// The command lines of processes `pids`, their arguments:
/// `/proc/<pid>/cmdline`. Those it can't read are left out.
#[cfg(target_os = "linux")]
fn command_lines(pids: &[u32]) -> HashMap<u32, Vec<String>> {
    pids.iter()
        .filter_map(|pid| {
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let args = parse_cmdline(&line);
            (!args.is_empty()).then_some((*pid, args))
        })
        .collect()
}

/// The command lines `ps -o pid=,command=` prints, a process a line: its
/// words ([`words_of`]).
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_ps(out: &str) -> HashMap<u32, Vec<String>> {
    out.lines()
        .filter_map(|line| {
            let (pid, line) = line.trim().split_once(char::is_whitespace)?;
            let args = words_of(line);
            (!args.is_empty()).then_some((pid.parse().ok()?, args))
        })
        .collect()
}

/// The longest path looked for in a command line, in bytes (`PATH_MAX`).
const PATH_WITHIN: usize = 1024;

/// The words of a command line whose arguments `ps` joined with spaces: a
/// path that is no file up to its first space is taken with the words after
/// it, up to where it is one (`/Users/me/My App/vite`), else left cut. Up to
/// the next one that starts a path only, so each is tried once.
fn words_of(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let mut ends = rest
            .match_indices(char::is_whitespace)
            .map(|(end, _)| end)
            .chain([rest.len()]);
        let first = ends.next().unwrap_or(rest.len());
        let end = if rest.starts_with('/') && !Path::new(&rest[..first]).is_file() {
            let until = rest.find(" /").unwrap_or(rest.len()).min(PATH_WITHIN);
            ends.take_while(|end| *end <= until)
                .find(|end| Path::new(&rest[..*end]).is_file())
                .unwrap_or(first)
        } else {
            first
        };
        words.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    words
}

/// The arguments of a `/proc/<pid>/cmdline`: NUL-separated, none empty.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_cmdline(line: &[u8]) -> Vec<String> {
    line.split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect()
}

/// The processes of `listeners`, once each.
fn pids_of(listeners: &[Listener]) -> Vec<u32> {
    let mut pids: Vec<u32> = listeners.iter().filter_map(|found| found.pid).collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::TcpListener;
    use std::process::{Child, Command, Stdio};

    use super::*;

    fn listener(address: &str, port: u16, pid: Option<u32>, process: Option<&str>) -> Listener {
        Listener {
            address: address.parse().unwrap(),
            port,
            pid,
            process: process.map(str::to_string),
        }
    }

    #[test]
    fn lsof_lists_each_process_listeners_by_address() {
        // As `lsof -nP -iTCP -sTCP:LISTEN -F pctn` prints it on macOS: `*` for
        // every address of either family.
        let out = "p678\ncrapportd\nf11\ntIPv4\nn*:62034\nf12\ntIPv6\nn*:62034\n\
                   p909\ncmoshi-hook\nf8\ntIPv4\nn127.0.0.1:24543\n\
                   p1200\ncnode\nf20\ntIPv6\nn[::1]:5173\nf21\ntIPv6\nn[::]:3000\n\
                   f22\ntIPv4\nn192.168.1.4:8080\n\
                   p1300\nclocalhost-only\nf3\ntIPv4\nnlocalhost:9000\n";
        assert_eq!(
            parse_lsof(out),
            vec![
                listener("0.0.0.0", 62034, Some(678), Some("rapportd")),
                listener("::", 62034, Some(678), Some("rapportd")),
                listener("127.0.0.1", 24543, Some(909), Some("moshi-hook")),
                listener("::1", 5173, Some(1200), Some("node")),
                listener("::", 3000, Some(1200), Some("node")),
                listener("192.168.1.4", 8080, Some(1200), Some("node")),
            ]
        );
        assert_eq!(parse_lsof(""), vec![]);
        // Two processes on every address of one port, one a family: the page
        // is the one's on IPv4, which the gateway reaches first.
        let both = "p20\ncpython\nf3\ntIPv6\nn*:5173\np10\ncvite\nf3\ntIPv4\nn*:5173\n";
        let vite = listener("0.0.0.0", 5173, Some(10), Some("vite"));
        assert_eq!(candidates(parse_lsof(both)), [vite]);
    }

    /// What this system's own tool says of a listener on every address of
    /// each family.
    #[test]
    fn a_listener_on_every_address_is_told_by_its_family() {
        for any in ["0.0.0.0", "::"] {
            let bound = TcpListener::bind((any, 0)).unwrap();
            let port = bound.local_addr().unwrap().port();
            let own = Some(std::process::id());
            let mut found = listeners().unwrap().into_iter();
            let found = found.find(|found| (found.port, found.pid) == (port, own));
            assert_eq!(found.unwrap().address, any.parse::<IpAddr>().unwrap());
        }
    }

    #[test]
    fn proc_net_tcp_lists_its_listening_sockets_with_their_inodes() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41234 1 0000000000000000 100 0 0 10 0\n\
           1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41235 1 0000000000000000 100 0 0 10 0\n\
           2: 0100007F:1435 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 41236 1 0000000000000000 20 4 30 10 -1\n";
        assert_eq!(
            parse_proc_net_tcp(tcp),
            vec![
                ("127.0.0.1:5173".parse().unwrap(), 41234),
                ("0.0.0.0:3000".parse().unwrap(), 41235),
            ]
        );
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 00000000000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51000 1 0000000000000000 100 0 0 10 0\n\
           1: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51001 1 0000000000000000 100 0 0 10 0\n\
           2: 0000000000000000FFFF00000100007F:2328 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51002 1 0000000000000000 100 0 0 10 0\n\
           3: bad\n";
        assert_eq!(
            parse_proc_net_tcp(tcp6),
            vec![
                ("[::1]:8080".parse().unwrap(), 51000),
                ("[::]:80".parse().unwrap(), 51001),
                ("[::ffff:127.0.0.1]:9000".parse().unwrap(), 51002),
            ]
        );
    }

    #[test]
    fn a_socket_is_owned_by_the_process_whose_fd_links_to_it() {
        let proc = std::env::temp_dir().join(format!("gss-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc);
        for (pid, links) in [
            ("41", &["socket:[100]", "/dev/null"][..]),
            ("42", &["socket:[200]", "socket:[300]"][..]),
            ("self", &["socket:[100]"][..]),
        ] {
            let fd = proc.join(pid).join("fd");
            std::fs::create_dir_all(&fd).unwrap();
            for (n, link) in links.iter().enumerate() {
                std::os::unix::fs::symlink(link, fd.join(n.to_string())).unwrap();
            }
        }
        std::fs::write(proc.join("42").join("comm"), "node\n").unwrap();
        std::fs::create_dir_all(proc.join("net")).unwrap();
        std::fs::write(
            proc.join("net").join("tcp"),
            "  sl  local_address rem_address   st\n\
               0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 200 1\n\
               1: 0100007F:1436 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 999 1\n",
        )
        .unwrap();
        let owners = socket_owners(&proc, &HashSet::from([100, 300, 999]));
        let listed = proc_listeners(&proc);
        std::fs::remove_dir_all(&proc).unwrap();
        assert_eq!(owners, HashMap::from([(100, 41), (300, 42)]));
        assert_eq!(
            listed,
            Ok(vec![
                listener("127.0.0.1", 5173, Some(42), Some("node")),
                listener("127.0.0.1", 5174, None, None),
            ])
        );
        assert!(proc_listeners(Path::new("/nonexistent-proc")).is_err());
    }

    #[test]
    fn lsof_says_each_process_s_working_folder() {
        // As `lsof -a -p 67560,1,73590 -d cwd -Fpn` printed it on macOS:
        // pid 1 is another user's, so it isn't there.
        let out = "p67560\nfcwd\nn/private/tmp\n\
                   p73590\nfcwd\nn/Users/me/Projects/my app\n\
                   p80\nfcwd\nnrelative/dir\n\
                   pbad\nfcwd\nn/nowhere\n\
                   p81\nfcwd\n";
        assert_eq!(
            parse_lsof_cwd(out),
            HashMap::from([
                (67560, PathBuf::from("/private/tmp")),
                (73590, PathBuf::from("/Users/me/Projects/my app")),
            ])
        );
        assert_eq!(parse_lsof_cwd(""), HashMap::new());
    }

    /// A command line as `ps` prints it: its words.
    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn ps_says_each_process_s_command_line() {
        // As `ps -ww -o pid=,command= -p 46013,46100,…` printed it on macOS.
        let out = "46013 next-server (v16.3.6)\n\
                   \x20 46100 node /Users/me/urbanmate/node_modules/.bin/vite\n\
                   46101 node /Users/me/urbanmate/node_modules/next/dist/bin/next dev\n\
                   \x20  801 python3 -m http.server 8000\n\
                   \x20 9999 /Library/Java/JavaVirtualMachines/temurin-21.jre/Contents/Home/bin/java \
                   -classpath /Users/me/.maestro/lib/maestro-cli.jar:/Users/me/.maestro/lib/kotlin.jar \
                   maestro.cli.AppKt studio\n\
                   bad line\n\
                   \x20 77\n\
                   \n";
        let lines = parse_ps(out);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!(lines[&46013], words("next-server (v16.3.6)"));
        assert_eq!(
            lines[&46100],
            words("node /Users/me/urbanmate/node_modules/.bin/vite")
        );
        assert_eq!(lines[&801], words("python3 -m http.server 8000"));
        assert_eq!(lines[&9999].len(), 5);
        assert_eq!(parse_ps(""), HashMap::new());
    }

    #[test]
    fn proc_cmdline_says_a_process_s_arguments() {
        assert_eq!(
            parse_cmdline(b"node\0/srv/app/node_modules/.bin/vite\0--port\x005173\0"),
            words("node /srv/app/node_modules/.bin/vite --port 5173")
        );
        // A process that renamed itself: its title, padded with NULs.
        assert_eq!(
            parse_cmdline(b"next-server (v16.3.6)\0\0\0\0"),
            vec!["next-server (v16.3.6)".to_string()]
        );
        assert_eq!(parse_cmdline(b""), Vec::<String>::new());
    }

    /// A fresh folder for a test, resolved; removed by the test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dunce::canonicalize(dir).unwrap()
    }

    #[test]
    fn a_preview_is_a_loopback_or_any_address_listener_once_per_port() {
        let found = vec![
            listener("::1", 5173, None, None),
            listener("127.0.0.1", 5173, Some(10), Some("node")),
            listener("0.0.0.0", 3000, Some(11), Some("ruby")),
            listener("::", 3000, Some(11), Some("ruby")),
            // Several processes on one port: the one the gateway reaches
            // (127.0.0.1 first, then ::1), as it is, never another's pid.
            listener("::1", 4001, Some(20), Some("vite")),
            listener("127.0.0.1", 4001, None, None),
            listener("::", 3002, Some(30), Some("node")),
            listener("0.0.0.0", 3002, Some(31), Some("python")),
            listener("::1", 5175, Some(40), Some("bun")),
            listener("::", 5175, Some(41), Some("deno")),
            listener("::ffff:127.0.0.1", 9000, None, None),
            // Loopback too, but the gateway never dials it.
            listener("127.0.0.2", 9001, None, None),
            listener("127.0.0.2", 9002, Some(50), None),
            listener("::1", 9002, Some(51), None),
            listener("192.168.1.4", 8080, Some(12), None),
            listener("100.101.1.2", 8081, Some(12), None),
        ];
        assert_eq!(
            candidates(found),
            vec![
                listener("0.0.0.0", 3000, Some(11), Some("ruby")),
                listener("0.0.0.0", 3002, Some(31), Some("python")),
                listener("127.0.0.1", 4001, None, None),
                listener("127.0.0.1", 5173, Some(10), Some("node")),
                listener("::", 5175, Some(41), Some("deno")),
                listener("::ffff:127.0.0.1", 9000, None, None),
                listener("::1", 9002, Some(51), None),
            ]
        );
    }

    #[test]
    fn a_port_speaks_http_when_its_answer_starts_so() {
        // As Node, Python's http.server, Go and WEBrick refuse
        // `classifying`.
        for http in [
            &b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"[..],
            b"HTTP/1.0 400 Bad request syntax ('GET / x HTTP/1.1')\r\n",
            b"HTTP/1.1 200 OK\r\n",
            b"HTTP/",
        ] {
            assert_eq!(speaks_http(http), Some(true), "{http:?}");
        }
        for not_http in [
            &b"SSH-2.0-OpenSSH_9.0\r\n"[..],
            b"http/1.1 400",
            b"<html>",
            b"HTTX",
            b"\x15\x03\x01",
        ] {
            assert_eq!(speaks_http(not_http), Some(false), "{not_http:?}");
        }
        for unsure in [&b""[..], b"H", b"HTTP"] {
            assert_eq!(speaks_http(unsure), None, "{unsure:?}");
        }
    }

    #[test]
    fn a_port_is_told_with_a_request_line_its_http_layer_refuses() {
        assert_eq!(
            classifying(5173),
            "GET / x HTTP/1.1\r\nHost: localhost:5173\r\nUser-Agent: gentle-shell-server\r\n\
             Content-Length: x\r\n\r\n"
        );
    }

    #[test]
    fn a_listener_is_asked_on_its_own_address() {
        let asked = |address: &str| addresses(&listener(address, 5173, None, None));
        let at = |address: &str| address.parse::<SocketAddr>().unwrap();
        assert_eq!(asked("127.0.0.1"), [at("127.0.0.1:5173")]);
        assert_eq!(asked("::ffff:127.0.0.1"), [at("127.0.0.1:5173")]);
        assert_eq!(asked("::1"), [at("[::1]:5173")]);
        assert_eq!(asked("127.0.0.2"), [at("127.0.0.2:5173")]);
        // On every address: as the gateway reaches it.
        for any in ["0.0.0.0", "::"] {
            assert_eq!(asked(any), [at("127.0.0.1:5173"), at("[::1]:5173")]);
        }
    }

    #[test]
    fn engram_is_told_by_its_own_program_not_by_a_mention() {
        let serve = words("/opt/homebrew/bin/engram serve 7437");
        assert!(is_engram(Some("engram"), &serve));
        // Either one alone says it.
        assert!(is_engram(None, &serve));
        assert!(is_engram(Some("engram"), &[]));
        assert!(is_engram(Some("engram.exe"), &[]));
        assert!(is_engram(None, &words(r"C:\Tools\Engram.EXE serve")));
        // Its path has a space, where `ps` cuts it.
        assert!(is_engram(
            Some("engram"),
            &words("/Users/My Name/go/bin/engram serve")
        ));
        // A project, a folder or an argument named engram isn't it.
        let vite = words("node /Users/me/engram/web/vite");
        assert!(!is_engram(Some("node"), &vite));
        assert!(!is_engram(None, &vite));
        assert!(!is_engram(None, &words("node engram")));
        assert!(!is_engram(None, &words("/Users/me/engram/bin/api serve")));
        assert!(!is_engram(
            Some("api"),
            &words("/Users/me/engram web/bin/api")
        ));
        assert!(!is_engram(Some("engram-web"), &words("./engram-web")));
        assert!(!is_engram(None, &[]));
    }

    /// `ps` joins the arguments with spaces: a path with some in it is taken
    /// whole when it names a file, else cut at the first, as it came.
    #[test]
    fn a_path_with_spaces_is_whole_in_a_command_line_when_it_is_a_file() {
        let dir = scratch("spaces");
        let bin = dir.join("My App 2/node_modules/.bin");
        std::fs::create_dir_all(&bin).unwrap();
        for file in [bin.join("vite"), bin.join("engram"), dir.join("api")] {
            std::fs::write(file, "").unwrap();
        }
        let (bin, dir) = (bin.to_str().unwrap(), dir.to_str().unwrap());
        let out = format!(
            "1 node {bin}/vite --port 5173\n\
             2 {bin}/engram serve 7437\n\
             3 node -r {bin}/vite {dir}/api start\n\
             4 node {dir}/My App 2/gone.js dev\n\
             5 node {dir}/My App 2 {bin}/vite\n\
             6 node /{} {bin}/vite\n",
            "x ".repeat(5_000)
        );
        let lines = parse_ps(&out);
        let short = |pid: u32| short_command(&lines[&pid], None);
        let commands = [1, 2, 3, 4, 5, 6].map(short);
        let engram = is_engram(None, &lines[&2]);
        let (first, fifth) = (lines[&1].clone(), lines[&5].clone());
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            commands,
            [
                Some("vite".into()),
                Some("engram".into()),
                Some("api".into()),
                // No file: cut at its space, as `ps` leaves it.
                Some("My".into()),
                Some("My".into()),
                Some("x".into()),
            ]
        );
        assert!(engram);
        assert_eq!(
            first,
            ["node", &format!("{bin}/vite"), "--port", "5173"].map(String::from)
        );
        // A folder is no file, and the path after it is another.
        assert_eq!(
            fifth,
            [
                "node",
                &format!("{dir}/My"),
                "App",
                "2",
                &format!("{bin}/vite")
            ]
            .map(String::from)
        );
    }

    /// A process in a folder of the test's choosing that listens on a free
    /// port of 127.0.0.1 and notes what it is asked: this test binary again,
    /// running [`dev_server`]. It ends when dropped, or with the test's
    /// process (its stdin closes).
    pub(crate) struct DevServer {
        child: Child,
        pub(crate) port: u16,
        log: PathBuf,
    }

    impl DevServer {
        /// Running `program`, this test binary or a copy of it, in `cwd`,
        /// its log in `dir`; it answers as an HTTP server refuses what it
        /// can't parse, or just closes unless it `answers`.
        pub(crate) fn start(program: &Path, cwd: &Path, dir: &Path, answers: bool) -> Self {
            static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let number = STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let log = dir.join(format!("dev-{number}.log"));
            let mut command = Command::new(program);
            command
                .args(["previews::tests::dev_server", "--exact", "--nocapture"])
                // An argument no page may show.
                .arg("token=hunter2")
                .env("GSS_DEV_SERVER", &log)
                .current_dir(cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if answers {
                command.env("GSS_DEV_ANSWERS", "1");
            }
            let child = command.spawn().unwrap();
            let mut server = Self {
                child,
                port: 0,
                log,
            };
            let until = Instant::now() + Duration::from_secs(30);
            while server.port == 0 {
                assert!(Instant::now() < until, "the dev server never listened");
                std::thread::sleep(Duration::from_millis(20));
                let log = std::fs::read_to_string(&server.log).unwrap_or_default();
                if let Some((port, _)) = log.split_once('\n') {
                    server.port = port.parse().unwrap();
                }
            }
            server
        }

        /// What each connection to it asked.
        fn asked(&self) -> Vec<String> {
            let log = std::fs::read_to_string(&self.log).unwrap();
            log.lines()
                .skip(1)
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    impl Drop for DevServer {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Not a test of its own: a [`DevServer`]'s process, when
    /// `GSS_DEV_SERVER` names its log; nothing otherwise.
    #[test]
    fn dev_server() {
        let Some(log) = std::env::var_os("GSS_DEV_SERVER") else {
            return;
        };
        let answers = std::env::var_os("GSS_DEV_ANSWERS").is_some();
        std::thread::spawn(|| {
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            std::process::exit(0);
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut log = std::fs::File::create(log).unwrap();
        writeln!(log, "{}", listener.local_addr().unwrap().port()).unwrap();
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let (mut head, mut chunk) = (Vec::new(), [0u8; 1024]);
            while !head.ends_with(b"\r\n\r\n") {
                match socket.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => head.extend_from_slice(&chunk[..read]),
                }
            }
            writeln!(log, "{}", Value::from(String::from_utf8_lossy(&head))).unwrap();
            if answers {
                let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
            }
        }
    }

    /// The only servers listed are those of a session's project that answer
    /// HTTP, on a port the gateway opens; and the only thing any is asked is
    /// the request its HTTP layer refuses.
    #[test]
    fn only_a_project_s_web_servers_are_listed_and_asked_one_odd_request() {
        let dir = scratch("servers");
        let (shop, other) = (dir.join("home/shop"), dir.join("home/other"));
        for folder in [shop.join(".git"), shop.join("web"), other.clone()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(shop.join("package.json"), r#"{"name":"coffee-shop"}"#).unwrap();
        let program = std::env::current_exe().unwrap();
        let engram = dir.join("engram");
        if std::fs::hard_link(&program, &engram).is_err() {
            std::fs::copy(&program, &engram).unwrap();
        }
        let start =
            |program: &Path, cwd: &Path, answers| DevServer::start(program, cwd, &dir, answers);
        let web = start(&program, &shop.join("web"), true);
        let closes = start(&program, &shop, false);
        let refused = start(&program, &shop, true);
        let memory = start(&engram, &shop, true);
        let outside = start(&program, &other, true);

        let home = dir.join("home");
        let opens = |port| port != refused.port;
        let listed = servers(vec![shop.join("web")], &home, opens);
        // A session in the home folder itself brings in none of them.
        let at_home = servers(vec![home.clone(), dir.clone()], &home, opens);
        let asked = [&web, &closes, &refused, &memory, &outside].map(DevServer::asked);
        std::fs::remove_dir_all(&dir).unwrap();

        let page = Page {
            project: "coffee-shop".into(),
            command: Some(program.file_name().unwrap().to_str().unwrap().into()),
            port: web.port,
        };
        assert_eq!((listed.pages, listed.why), (vec![page], None));
        assert_eq!((at_home.pages, at_home.why), (vec![], None));
        let odd = |server: &DevServer| vec![classifying(server.port)];
        assert_eq!(asked, [odd(&web), odd(&closes), vec![], vec![], vec![]]);
    }

    /// In the C locale, as launchd starts the server, `lsof` and `ps` would
    /// write what isn't ASCII some other way: this test again, in it.
    #[test]
    fn accents_in_a_project_and_a_command_are_read_in_the_c_locale() {
        const CHILD: &str = "GSS_C_LOCALE";
        if std::env::var_os(CHILD).is_none() {
            let name = "accents_in_a_project_and_a_command_are_read_in_the_c_locale";
            let output = Command::new(std::env::current_exe().unwrap())
                .args([&format!("previews::tests::{name}"), "--exact"])
                .env(CHILD, "1")
                .env("LC_ALL", "C")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{said}");
            assert!(said.contains("1 passed"), "{said}");
            return;
        }
        let dir = scratch("accents");
        let project = dir.join("home/cafetería ñandú");
        std::fs::create_dir_all(&project).unwrap();
        let (own, program) = (std::env::current_exe().unwrap(), dir.join("menú"));
        if std::fs::hard_link(&own, &program).is_err() {
            std::fs::copy(&own, &program).unwrap();
        }
        let server = DevServer::start(&program, &project, &dir, true);
        let pid = server.child.id();
        let cwds = process_cwds(&[pid]).unwrap();
        let lines = command_lines(&[pid]);
        let found = servers(vec![project.clone()], &dir.join("home"), |_| true);
        std::fs::remove_dir_all(&dir).unwrap();
        // Each tool on its own, so neither hides the other.
        let command = short_command(&lines[&pid], None);
        assert_eq!(
            (cwds.get(&pid), command.as_deref()),
            (Some(&project), Some("menú"))
        );
        let page = Page {
            project: "cafetería ñandú".into(),
            command: Some("menú".into()),
            port: server.port,
        };
        assert_eq!((found.pages, found.why), (vec![page], None));
    }

    #[test]
    fn a_session_folder_s_project_is_its_nearest_repository_else_itself() {
        let dir = scratch("roots");
        // The home folder is a repository of dotfiles.
        let home = dir.join("me");
        let (repo, inner) = (home.join("repo"), home.join("repo/vendor/inner"));
        let (worktree, plain) = (dir.join("worktree"), home.join("plain/app"));
        for folder in [
            home.join(".git"),
            repo.join(".git"),
            repo.join("app/src"),
            inner.join(".git"),
            inner.join("lib"),
            worktree.join("web"),
            plain.clone(),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        // A worktree's `.git` is a file.
        std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").unwrap();
        std::os::unix::fs::symlink(repo.join("app"), dir.join("link")).unwrap();
        std::os::unix::fs::symlink(&home, dir.join("to-home")).unwrap();
        std::fs::write(dir.join("file"), "").unwrap();
        let cases = [
            (repo.join("app/src"), Some(&repo)),
            (repo.clone(), Some(&repo)),
            // Nested: the inner repository's own.
            (inner.join("lib"), Some(&inner)),
            (worktree.join("web"), Some(&worktree)),
            // No repository but home's: the folder.
            (plain.clone(), Some(&plain)),
            // A link: where it leads.
            (dir.join("link"), Some(&repo)),
            // The home folder, and those that hold it.
            (home.clone(), None),
            (dir.join("to-home"), None),
            (dir.clone(), None),
            (PathBuf::from("/"), None),
            (dir.join("gone"), None),
            (dir.join("file"), None),
            (PathBuf::from("relative/app"), None),
        ];
        let roots = cases
            .clone()
            .map(|(folder, _)| project_root(&folder, &home));
        let folders = || vec![repo.join("app/src"), dir.join("link"), inner.join("lib")];
        // A home reached by a link is resolved too.
        let listed = project_roots(folders(), &dir.join("to-home"));
        std::fs::remove_dir_all(&dir).unwrap();
        for ((folder, expected), root) in cases.iter().zip(&roots) {
            assert_eq!(root.as_ref(), *expected, "{}", folder.display());
        }
        assert_eq!(listed, (vec![repo, inner], false));
    }

    /// A folder that never answers holds nobody past the deadline: the others
    /// are told, and it isn't asked again until it answers; with so many like
    /// it, no other is asked.
    #[test]
    fn a_folder_that_never_answers_is_left_out_and_not_asked_again() {
        let folders: &Folders = Box::leak(Box::new(Folders(Mutex::default())));
        let deadline = Duration::from_millis(200);
        let (go_on, held) = mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let ask = |names: Vec<String>| {
            let (held, asked) = (held.clone(), asked.clone());
            let began = Instant::now();
            let names = names.into_iter().map(PathBuf::from);
            let (answers, late) = folders.ask(names, deadline, move |folder| {
                asked.lock().unwrap().push(folder.to_path_buf());
                if folder.starts_with("gone") {
                    let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(20));
                }
                (!folder.starts_with("none")).then_some(())
            });
            assert!(began.elapsed() < Duration::from_secs(5));
            let mut answers: Vec<_> = answers.into_keys().collect();
            answers.sort();
            (answers, late)
        };
        let named = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let here = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            ask(named(&["a", "none", "b", "a"])),
            (here(&["a", "b"]), false)
        );
        assert_eq!(ask(named(&["gone/0", "a"])), (here(&["a"]), true));
        assert_eq!(ask(named(&["gone/0", "b"])), (here(&["b"]), true));
        let times = |folder: &str| {
            let asked = asked.lock().unwrap();
            asked
                .iter()
                .filter(|one| **one == Path::new(folder))
                .count()
        };
        assert_eq!(times("gone/0"), 1);
        let more = (0..FOLDERS_STUCK + 5).map(|at| format!("gone/{at}"));
        assert_eq!(ask(more.collect()), (vec![], true));
        assert_eq!(folders.0.lock().unwrap().len(), FOLDERS_STUCK);
        assert_eq!(ask(named(&["c"])), (vec![], true));
        assert_eq!(times("c"), 0);
        // They answer at last.
        drop(go_on);
        let until = Instant::now() + Duration::from_secs(10);
        while !folders.0.lock().unwrap().is_empty() {
            assert!(Instant::now() < until, "they never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            ask(named(&["c", "gone/0"])),
            (here(&["c", "gone/0"]), false)
        );
    }

    /// A folder another search is asking isn't one that doesn't answer: its
    /// answer is waited for, whatever each asks of it.
    #[test]
    fn a_folder_another_search_is_asking_is_waited_for() {
        let folders: &Folders = Box::leak(Box::new(Folders(Mutex::default())));
        let deadline = Duration::from_secs(20);
        let shop = || [PathBuf::from("shop")];
        let (go_on, held) = mpsc::channel::<()>();
        let (tell, begun) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let first = std::thread::spawn(move || {
            folders.ask(shop(), deadline, move |_| {
                let _ = tell.send(());
                let _ = held.lock().unwrap().recv();
                Some("root")
            })
        });
        begun.recv().unwrap();
        let other = std::thread::spawn(move || folders.ask(shop(), deadline, |_| Some(5173)));
        // Time for it to find the folder being asked: with less, it only
        // finds it free.
        std::thread::sleep(Duration::from_millis(100));
        drop(go_on);
        let [folder] = shop();
        let expected = (HashMap::from([(folder.clone(), "root")]), false);
        assert_eq!(first.join().unwrap(), expected);
        let expected = (HashMap::from([(folder, 5173)]), false);
        assert_eq!(other.join().unwrap(), expected);
    }

    #[test]
    fn a_folder_is_in_a_project_by_whole_components_once_resolved() {
        let dir = scratch("inside");
        let (app, inner) = (dir.join("a/app"), dir.join("a/app/vendor/inner"));
        for folder in [app.join("web"), dir.join("a/application"), inner.join("x")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::os::unix::fs::symlink(app.join("web"), dir.join("link")).unwrap();
        let roots = [app.clone(), inner.clone()];
        let place = |folder: &Path| project_of(folder, &roots);
        let answers = [
            place(&app),
            place(&dir.join("a/app/web/../web")),
            place(&dir.join("link")),
            // Nested: the innermost.
            place(&inner.join("x")),
            place(&dir.join("a/application")),
            place(&dir.join("a")),
            place(&app.join("gone")),
        ];
        std::fs::remove_dir_all(&dir).unwrap();
        let web = || Some((app.join("web"), app.clone()));
        assert_eq!(
            answers,
            [
                Some((app.clone(), app.clone())),
                web(),
                web(),
                Some((inner.join("x"), inner.clone())),
                None,
                None,
                None,
            ]
        );
    }

    #[test]
    fn a_server_s_command_is_its_script_or_its_program_by_name() {
        for (line, process, expected) in [
            // Renamed: its title's first word.
            ("next-server (v16.3.6)", "node", "next-server"),
            ("puma 6.4.2 (tcp://127.0.0.1:3000) [app]", "ruby", "puma"),
            ("nginx: worker process", "nginx", "nginx"),
            // An interpreter's: its script or module.
            ("node /x/node_modules/.bin/vite", "node", "vite"),
            ("node /x/next/dist/bin/next dev", "node", "next"),
            ("python3 -m http.server 8000", "Python", "http.server"),
            ("/usr/bin/python3.12 manage.py runserver", "", "manage.py"),
            ("node --inspect server.js --port 3000", "", "server.js"),
            ("bun run dev", "bun", "dev"),
            ("deno run -A main.ts", "deno", "main.ts"),
            ("node", "node", "node"),
            // Options whose value comes apart: past their value.
            ("node -r dotenv/config app.ts", "node", "app.ts"),
            (
                "node --import tsx --conditions dev server.ts",
                "",
                "server.ts",
            ),
            ("node --require=ts-node/register app.ts", "", "app.ts"),
            ("deno run -c deno.json --allow-net main.ts", "", "main.ts"),
            ("bun --cwd web run dev", "bun", "dev"),
            ("python3 -W ignore manage.py runserver", "", "manage.py"),
            ("python3 -X dev -m uvicorn app:main", "", "uvicorn"),
            ("python3 -uW ignore manage.py", "", "manage.py"),
            ("deno serve --port 8000 main.ts", "deno", "main.ts"),
            ("node --max-old-space-size=4096 server.js", "", "server.js"),
            ("node --watch --no-warnings -- server.js", "", "server.js"),
            // One that may or may not take the next word: its program.
            ("deno serve --new-option 8000 main.ts", "deno", "deno"),
            ("node --new-option 9000 app.ts", "node", "node"),
            ("bun --new-option 9000 run dev", "bun", "bun"),
            ("python3 -Z 9000 manage.py", "", "python3"),
            // Its value may hold spaces, which `ps` doesn't tell apart.
            ("node --title my server app.ts", "node", "node"),
            ("node --title=my server app.ts", "node", "node"),
            ("bun --define=KEY=my server run dev", "bun", "bun"),
            // One that never does.
            ("node --inspect=0.0.0.0:9229 app.ts", "node", "app.ts"),
            ("deno run --allow-net=box:80 main.ts", "deno", "main.ts"),
            // Anything else: its program.
            ("/usr/lib/jvm/bin/java -cp a.jar Main", "java", "java"),
            ("/opt/homebrew/bin/hugo server -D", "hugo", "hugo"),
        ] {
            let process = Some(process).filter(|name| !name.is_empty());
            let name = short_command(&words(line), process);
            assert_eq!(name.as_deref(), Some(expected), "{line}");
            // Linux gives a title as one argument.
            let title = short_command(&[line.to_string()], process);
            assert_eq!(title.as_deref(), Some(expected), "{line}");
        }
        assert_eq!(short_command(&[], Some("node")), Some("node".into()));
        assert_eq!(short_command(&[], None), None);
    }

    /// A command line can hold secrets: no argument, code nor address of
    /// one is ever its name.
    #[test]
    fn a_server_s_command_never_shows_what_else_its_line_says() {
        for line in [
            "node server.js hunter2",
            "/srv/bin/api --token hunter2",
            "api --token=hunter2",
            "api: serving hunter2",
            "API_TOKEN=hunter2 serve",
            "/srv/worker https://box/hunter2",
            "node -e serve('hunter2')",
            "node --eval=const key = hunter2",
            "node -pe hunter2",
            "node - hunter2",
            "bun exec hunter2",
            "deno eval hunter2",
            "deno run https://me:hunter2@box",
            "deno run https://box/main.ts?token=hunter2",
            "deno serve --port hunter2",
            "deno serve --new-option hunter2 main.ts",
            "node --new-option hunter2",
            "node --title my hunter2 app.ts",
            // `ps` doesn't say where a value ends, after its `=` either.
            "node --title=my hunter2 app.ts",
            "node --title=my hunter2",
            "node --env-file=./my hunter2 app.ts",
            "node --require=./my hunter2 app.ts",
            "node --import=file:///my hunter2 app.ts",
            "node --max-old-space-size=4096 --title=my hunter2 app.ts",
            "bun --define=KEY=my hunter2 run dev",
            "bun run --define=KEY=my hunter2 dev",
            "deno run --allow-read=./my hunter2 main.ts",
            "bun --define KEY=my hunter2 run dev",
            "python3 -uX hunter2",
            "python3 --new-option hunter2",
            "python3 -c hunter2",
            "python3 -uc hunter2",
            "python3 -mserve hunter2",
            "python3 -m serve hunter2",
        ] {
            for args in [words(line), vec![line.to_string()]] {
                let name = short_command(&args, Some("api"));
                let told = name
                    .as_deref()
                    .is_some_and(|name| !name.contains("hunter2"));
                assert!(told, "{line}: {name:?}");
            }
        }
    }

    #[test]
    fn a_project_is_named_by_its_package_else_by_its_folder() {
        let dir = scratch("names");
        let (shop, plain) = (dir.join("shop"), dir.join("plain"));
        for folder in [
            "shop/apps/web/src",
            "shop/apps/api",
            "shop/ui",
            "plain/server",
        ] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for (file, text) in [
            // Above the projects: not theirs.
            ("package.json", r#"{"name":"outer"}"#),
            ("shop/package.json", r#"{"name":"coffee-shop"}"#),
            ("shop/apps/web/package.json", r#"{"name":"  @coffee/web "}"#),
            ("shop/apps/api/package.json", "not json"),
            ("shop/ui/package.json", r#"{"private":true}"#),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let names = [
            project_name(&shop.join("apps/web/src"), &shop),
            project_name(&shop.join("apps/api"), &shop),
            project_name(&shop.join("ui"), &shop),
            project_name(&shop, &shop),
            project_name(&plain.join("server"), &plain),
        ];
        std::fs::remove_dir_all(&dir).unwrap();
        let shop = "coffee-shop";
        assert_eq!(names, ["@coffee/web", shop, shop, shop, "plain"]);
    }
}
