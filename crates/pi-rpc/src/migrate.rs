//! The embedded Gentle Shell keeps a home of its own (`<app data dir>/shell`,
//! [`crate::embedded`]), so the first time it is used it starts empty while
//! the user's sign-ins, conversations and settings sit in the home the app
//! used before (gentle-ai's managed install, `~/.gentle-shell`, or whatever
//! `config.json` / `GENTLE_SHELL_ARGS` chose: [`crate::home`]). This copies
//! what the new home lacks from that one, once, before the first Gentle
//! Shell starts in it (the app at startup, through
//! [`crate::adopt_standalone_config`], before any window or tab exists;
//! `gentle-shell-server` before it restores its sessions; and, whatever ran
//! first, a restored `--session` through [`migrated_session`], which waits
//! for or runs it before it resolves the path):
//!
//! - the Pi agent dir (`auth.json`, `models.json`, `settings.json`,
//!   `sessions/`, `mcp.json`, extensions, skills, prompts, themes,
//!   `AGENTS.md`, …), except what Pi re-creates in the new home itself:
//!   installed packages (`npm/`, `git/`: `settings.json` still lists them and
//!   Pi installs missing ones at startup, with the shipped Node and into the
//!   new home), downloaded tools (`bin/`), caches (`tmp/`, `pi-pretty/`),
//!   logs and its own lock and temporary files (`*.lock`, `*.tmp`; only at
//!   its top, where Pi keeps them: an extension's `yarn.lock` comes along);
//! - the Gentle AI config folder (profiles, permission mode, the Claude
//!   bridge, …), and an older `<home>/gentle-ai` that
//!   [`crate::adopt_standalone_config`] has not adopted yet;
//! - the launcher config's `provisioned` record for that agent dir, under
//!   the new agent dir's key, so Setup (and the launcher) see it set up. Not
//!   its `home` mode, which would send the embedded Shell elsewhere.
//!
//! Links (symlinks, and junctions on Windows) are never followed: a skill or
//! extension linked to a working repository would otherwise bring its
//! `node_modules`, `.git` and local secrets, and a link that loops would be
//! copied again and again. Each is recreated as a link naming the same
//! place, so Pi still loads what the user linked: a relative link that never
//! goes above the folder being copied keeps its text (it names the copy);
//! one that does gets its original folder's absolute path joined with that
//! text, so it resolves as it did. Where the system
//! refuses to create links (Windows without Developer Mode, for symlinks and
//! for the junctions recreated as them), a link to a folder is replaced by a
//! copy of that folder (not following the links inside it, at most
//! [`LINK_COPY_FILES`] files and folders and [`LINK_COPY_BYTES`]; a larger
//! one is left
//! out), recorded in the marker's `skipped`; a link to a file is recorded as
//! failed.
//!
//! Files keep their permission bits (`fs::copy`) and so do the folders it
//! creates (a private `sessions/` stays private whatever the umask); a
//! folder the new home already had keeps its own. A folder an entry under
//! which failed stays its owner's only (`0700`), so a later start can still
//! copy that entry into it, even from a read-only source folder; the marker
//! lists it (`private`), and it gets the source's bits once nothing under
//! it is retried any more (copied, gone, or given up).
//!
//! Nothing that exists in the new home is overwritten (the launcher config
//! only gains the missing key; a file or link is put in place only where
//! nothing is, so one another writer put there first is kept) and nothing
//! is written through a link the new home has (nor through a temporary name
//! a cut-off run left). The old home is only read; one that can't be
//! reached is a failure, retried. The older config folder never takes the
//! place of a current config entry whose copy failed: it waits for that
//! retry. Copying, not moving: the user's own `gentle-shell` keeps using it.
//!
//! What it leaves out on purpose (a socket or a pipe, a folder deeper than
//! [`MAX_DEPTH`]) is listed in the marker's `skipped` and printed on stderr.
//!
//! One entry that can't be copied (unreadable, a link the system refuses, a
//! full disk) is recorded and skipped; the rest, the config folder and the
//! setup record are still attempted, and the marker lists what failed
//! (also printed on stderr). The old home keeps all of it, so nothing is
//! lost, and the app's and the server's later starts retry those entries
//! (and only those: what the user deletes in the new home stays deleted)
//! until each copies, its source is gone, or [`MAX_ATTEMPTS`] runs tried
//! it, so a passing error (a file another program holds, a full disk) heals
//! by itself. A restored tab doesn't retry; it only waits for the first run.
//! A folder that failed part way gets what it still lacks; one where the
//! new home now has a file or a link is listed in `skipped`. A failure a
//! retry can't map back to what it was copying stays in the marker,
//! no longer retried. A previous launcher config that exists but can't be
//! read is such a failure too, not a home without a setup record.
//!
//! The marker also records whether the old home was set up (`setUp`, what
//! Setup reads instead of that home). Once read it is kept; unknown (its
//! settings or launcher config couldn't be read, `null`) or absent (a
//! marker from before it was recorded, which alone makes a start retry),
//! a later start that retries reads it again while that home is there.
//!
//! A restored tab that resumed a conversation from the old home while the
//! migration ran elsewhere (see the bounded wait below) adds turns its copy
//! lacks: [`migrated_session`] appends them to the copy at the next resume,
//! when the copy is exactly how the old file begins (a copy that went on by
//! itself is left alone), so the history doesn't split. Resumes do it one
//! at a time (a lock file in the new home, across the app and the server);
//! one that can't bring the copy up to date resumes the old file instead.
//!
//! Crash-safe and once: each file is written under a temporary name, flushed
//! to disk and renamed into place, so a file cut off never counts as copied;
//! a run that stops half way is resumed by the next one (only what is still
//! missing is copied); a marker, written last once the copies and their
//! folders are on disk (a folder that can't be flushed leaves no marker),
//! ends it (after it, only the failures it lists are
//! tried again, above). App and server may run it at the
//! same time: an exclusive lock on a file in the new home (released by the
//! system if a process dies) makes the second wait and then find the marker.
//! That wait is bounded ([`LOCK_WAIT`]) and happens once per process: a
//! process that holds the lock longer (a huge sessions folder, a hung
//! server) gives the first caller a `TimedOut` error, and it starts without
//! migrating; its restored tabs then resume from the old home at once
//! (without waiting again), which still has every conversation, and the
//! next start finds the marker. Where the file system can't lock files
//! (unsupported, or `ENOLCK` on an NFS mount without a lock daemon), it
//! runs without the lock, each run under its own temporary names.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value, json};

/// A Gentle Shell home: its Pi agent dir, its Gentle AI config folder and
/// its launcher config (`config.json`), where `provisioned` lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeLayout {
    pub agent: PathBuf,
    pub config: PathBuf,
    pub launcher_config: PathBuf,
}

/// What a migration did: the files (and links) it wrote in the new home,
/// what it could not copy and what it left out on purpose (a socket or a
/// pipe, a folder deeper than it goes; the source path and why), or that an
/// earlier one had already finished.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Migration {
    pub copied: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
    pub skipped: Vec<(PathBuf, String)>,
    pub already_done: bool,
}

/// Written last, beside the new launcher config: the home it came from and
/// what failed.
const MARKER: &str = "migrated-from.json";

/// Held while a migration runs.
const LOCK: &str = ".migration.lock";

/// Held while a resume brings a conversation's copy up to date.
const CATCH_UP_LOCK: &str = ".catch-up.lock";

/// How long a start waits for another process's migration.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// How many runs in all try an entry that failed: the first and the starts
/// after it.
const MAX_ATTEMPTS: u64 = 5;

/// What a failure was copying (its marker `tree`), so a later start retries
/// it with the same source, destination and rules.
const AGENT_TREE: &str = "agent";
const CONFIG_TREE: &str = "config";
const LEGACY_TREE: &str = "legacy";
const SETUP_TREE: &str = "provisioned";

/// A file being copied, before it is renamed into place.
const PARTIAL: &str = ".migrating";

/// `adopt_standalone_config`'s marker in a config folder that adopted the
/// older one.
const ADOPTED_MARKER: &str = ".adopted-standalone-config";

/// What Pi re-creates in the agent dir by itself.
const AGENT_SKIP: &[&str] = &[
    "npm",
    "git",
    "bin",
    "tmp",
    "pi-pretty",
    "mcp.log",
    "pi-debug.log",
    "crashes.json",
];

/// How much of a linked folder is copied instead, where the system refuses
/// to create the link (entries: files and folders, and bytes): past either,
/// the folder is left out (recorded).
const LINK_COPY_FILES: u64 = 2_000;
const LINK_COPY_BYTES: u64 = 64 << 20;

/// Deeper than any session tree; links are never followed, so this only
/// guards against a pathological folder.
const MAX_DEPTH: usize = 32;

/// The embedded Gentle Shell's home, when it is the one chosen.
fn embedded_layout() -> Option<HomeLayout> {
    let install = crate::launch::chosen_embedded_install()?;
    let homes = install.homes();
    Some(HomeLayout {
        agent: homes.agent,
        config: homes.config,
        launcher_config: install.config_file(),
    })
}

/// Fill the embedded Gentle Shell's home from the previous one, when the
/// embedded Shell is the one chosen (else nothing). See the module docs.
/// What failed is printed on stderr.
pub fn migrate_embedded_home() -> io::Result<Migration> {
    let Some(to) = embedded_layout() else {
        return Ok(Migration::default());
    };
    reported(migrate_home(&crate::home::previous_layout(), &to))
}

/// Print what a migration could not copy or left out.
fn reported(result: io::Result<Migration>) -> io::Result<Migration> {
    const SHOWN: usize = 20;
    if let Ok(migration) = &result {
        for (path, why) in migration.skipped.iter().take(SHOWN) {
            eprintln!(
                "left {} out of the copy of the previous Gentle Shell home: {why}",
                path.display()
            );
        }
        for (path, error) in migration.failed.iter().take(SHOWN) {
            eprintln!(
                "could not copy {} from the previous Gentle Shell home: {error}",
                path.display()
            );
        }
        if migration.failed.len() > SHOWN {
            eprintln!(
                "… and {} more not copied from the previous Gentle Shell home",
                migration.failed.len() - SHOWN
            );
        }
    }
    result
}

/// Copy into `to` what it lacks from `from`, once (see the module docs),
/// waiting at most [`LOCK_WAIT`] for another process's run.
pub fn migrate_home(from: &HomeLayout, to: &HomeLayout) -> io::Result<Migration> {
    migrate_home_within(from, to, LOCK_WAIT)
}

/// [`migrate_home`] waiting at most `wait` for another process's run: past
/// it, a `TimedOut` error and nothing done.
pub fn migrate_home_within(
    from: &HomeLayout,
    to: &HomeLayout,
    wait: Duration,
) -> io::Result<Migration> {
    migrate(from, to, wait, true)
}

/// [`migrate_home_within`]; `retry`: once it ended, retry what it recorded
/// as failed (a start does; a restored tab only needs it ended).
fn migrate(
    from: &HomeLayout,
    to: &HomeLayout,
    wait: Duration,
    retry: bool,
) -> io::Result<Migration> {
    let home = to
        .launcher_config
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let done = || Migration {
        already_done: true,
        ..Migration::default()
    };
    // Written last and atomically: once there, nothing is left to wait for
    // but the retries, which never wait (another process is doing them).
    let ended = home.join(MARKER).exists();
    if ended && !(retry && read_json(&home.join(MARKER)).is_some_and(|m| redone(&m))) {
        return Ok(done());
    }
    std::fs::create_dir_all(&home)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(LOCK))?;
    // Only the first caller in a process waits: once one gave up, the
    // others (each restored tab) go on at once while the other process
    // still holds it.
    let wait = match ended || gave_up(&home) {
        true => Duration::ZERO,
        false => wait,
    };
    // Held until `lock` drops, at the end of this function.
    let locked = match acquire(&lock, wait) {
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            if ended {
                return Ok(done());
            }
            remember_gave_up(&home);
            return Err(error);
        }
        locked => locked?,
    };
    if home.join(MARKER).exists() {
        return match read_json(&home.join(MARKER)) {
            Some(marker) if retry && redone(&marker) => Run::new(&home, locked).retry(to, &marker),
            _ => Ok(done()),
        };
    }
    let mut run = Run::new(&home, locked);
    if same_dir(&from.agent, &to.agent) {
        run.set_up = Some(false);
        return run.finish(from, to);
    }
    run.set_up = set_up(from);
    run.tree = AGENT_TREE;
    run.copy_tree(&from.agent, &to.agent, &agent_skip);
    let skip_config = config_skip(from);
    if !same_dir(&from.config, &to.config) {
        run.tree = CONFIG_TREE;
        run.copy_tree(&from.config, &to.config, &skip_config);
    }
    if let Some(legacy) = legacy_config(from)
        && !same_dir(&legacy, &to.config)
    {
        run.tree = LEGACY_TREE;
        run.defer = Some((legacy.clone(), from.config.clone()));
        run.copy_tree(&legacy, &to.config, &skip_config);
        run.defer = None;
    }
    run.tree = SETUP_TREE;
    run.provisioned(from, to);
    run.finish(from, to)
}

/// Whether `from` was set up: its settings list gentle-engram (all a
/// `--link` setup leaves) or its launcher config has its setup record.
/// `None` when neither says so and one of them exists but can't be read:
/// nobody knows yet (a later retry reads it again).
fn set_up(from: &HomeLayout) -> Option<bool> {
    // Missing: no; unreadable: unknown; not JSON: read, nothing in it.
    let read = |path: &Path| match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice::<Value>(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let engram = |source: &str| {
        let name = source.strip_prefix("npm:").unwrap_or_default();
        name == "gentle-engram" || name.starts_with("gentle-engram@")
    };
    let keys = [
        home_key(&from.agent),
        text_of(dunce::simplified(&from.agent)),
    ];
    let settings = read(&from.agent.join("settings.json"));
    let config = read(&from.launcher_config);
    let listed = settings
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .is_some_and(|settings| {
            settings["packages"].as_array().is_some_and(|packages| {
                (packages.iter())
                    .filter_map(|p| p.as_str().or(p["source"].as_str()))
                    .any(engram)
            })
        });
    let recorded = config
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .is_some_and(|config| {
            keys.iter()
                .any(|key| config["provisioned"][key].is_object())
        });
    match listed || recorded {
        true => Some(true),
        false => (settings.is_ok() && config.is_ok()).then_some(false),
    }
}

/// Whether an ended run (`marker`) has something for a later start: a
/// failure it still retries, or no `setUp` at all (written before it was
/// recorded) while the home it names is there to read it from.
fn redone(marker: &Value) -> bool {
    pending(marker)
        || (marker.get("setUp").is_none()
            && marker_path(marker, "agent").is_some_and(|agent| agent.is_dir()))
}

/// The homes whose migration a caller in this process gave up waiting for.
static GAVE_UP: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn gave_up(home: &Path) -> bool {
    GAVE_UP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
}

fn remember_gave_up(home: &Path) {
    GAVE_UP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf());
}

/// What the agent dir's copy leaves out: Pi's own, only at its top.
fn agent_skip(depth: usize, name: &str) -> bool {
    depth == 0 && (AGENT_SKIP.contains(&name) || name.ends_with(".lock") || name.ends_with(".tmp"))
}

/// What a config folder's copy leaves out: the adoption marker, and the
/// launcher config when it sits at the folder's top (its record is merged).
fn config_skip(from: &HomeLayout) -> impl Fn(usize, &str) -> bool + '_ {
    move |depth: usize, name: &str| {
        name == ADOPTED_MARKER
            || (depth == 0
                && from.launcher_config.file_name().is_some_and(|n| n == name)
                && from.launcher_config.parent() == Some(from.config.as_path()))
    }
}

/// The folder an older launcher kept beside the agent dir, unless the
/// current one already adopted it (then it is history).
fn legacy_config(from: &HomeLayout) -> Option<PathBuf> {
    let legacy = from.agent.parent()?.join("gentle-ai");
    (legacy != from.config && !from.config.join(ADOPTED_MARKER).exists()).then_some(legacy)
}

/// A marker's failures that a later start still retries.
fn pending(marker: &Value) -> bool {
    marker["failed"]
        .as_array()
        .is_some_and(|failed| failed.iter().filter_map(Failure::of).any(|f| f.retried()))
}

/// Take `lock`, waiting at most `wait`: true when held, false when the file
/// system can't lock files (the run goes on without it).
fn acquire(lock: &File, wait: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + wait;
    let timed_out = || {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "another process is still copying the previous Gentle Shell home",
        )
    };
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(true),
            // Tried at once (even with no wait); a later attempt only
            // before the deadline, so a waiter that wakes past it never
            // takes on the whole copy.
            Err(TryLockError::WouldBlock) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(timed_out());
                }
                std::thread::sleep(left.min(Duration::from_millis(50)));
                if Instant::now() >= deadline {
                    return Err(timed_out());
                }
            }
            Err(TryLockError::Error(error)) if locks_unsupported(&error) => return Ok(false),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// The file system can't lock files: unsupported, `ENOLCK` (an NFS mount
/// without a lock daemon), "operation not supported" (some network and
/// FUSE file systems), or Windows' "invalid function" / "not supported"
/// from a share that doesn't lock.
fn locks_unsupported(error: &io::Error) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const CODES: &[i32] = &[37, 95];
    #[cfg(target_vendor = "apple")]
    const CODES: &[i32] = &[77, 45, 102];
    #[cfg(all(
        unix,
        not(any(target_os = "linux", target_os = "android", target_vendor = "apple"))
    ))]
    const CODES: &[i32] = &[77, 45];
    #[cfg(windows)]
    const CODES: &[i32] = &[1, 50];
    #[cfg(not(any(unix, windows)))]
    const CODES: &[i32] = &[];
    error.kind() == io::ErrorKind::Unsupported
        || error
            .raw_os_error()
            .is_some_and(|code| CODES.contains(&code))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((dunce::canonicalize(a), dunce::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// A path as text for the marker (JSON can't hold a non-UTF-8 one).
fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `value` with each of `paths` (key, path) as text under its key and, when
/// the text can't spell it (not UTF-8), its native spelling under
/// `native.<key>` too ([`native_hex`]), which [`marker_path`] prefers.
fn with_paths(mut value: Value, paths: &[(&str, &Path)]) -> Value {
    let mut native = serde_json::Map::new();
    for (key, path) in paths {
        value[*key] = json!(text_of(path));
        if let Some(hex) = native_hex(path) {
            native.insert((*key).to_string(), json!(hex));
        }
    }
    if !native.is_empty() {
        value["native"] = Value::Object(native);
    }
    value
}

/// The path [`with_paths`] kept under `key` of `value`: its native spelling
/// when there, else its text (all a marker written before kept).
fn marker_path(value: &Value, key: &str) -> Option<PathBuf> {
    (value["native"][key].as_str().and_then(from_native_hex))
        .or_else(|| value[key].as_str().map(PathBuf::from))
}

/// Whether `path` is `prefix` or lies in it, each name compared as a volume
/// that ignores case would (folded): two names that differ only in case
/// may be one file in the new home.
fn starts_with_any_case(path: &Path, prefix: &Path) -> bool {
    let fold = |path: &Path| -> Vec<String> {
        (path.components())
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    fold(path).starts_with(&fold(prefix))
}

/// An entry that could not be copied, as the marker keeps it.
#[derive(Debug, Clone)]
struct Failure {
    path: PathBuf,
    error: String,
    /// What it was copying (`*_TREE`); empty when unknown (never retried).
    tree: String,
    /// The runs that tried it.
    attempts: u64,
}

impl Failure {
    fn of(entry: &Value) -> Option<Self> {
        let native = entry["nativePath"].as_str().and_then(from_native_hex);
        Some(Self {
            path: native.or_else(|| entry["path"].as_str().map(PathBuf::from))?,
            error: entry["error"].as_str().unwrap_or_default().to_string(),
            tree: entry["tree"].as_str().unwrap_or_default().to_string(),
            attempts: entry["attempts"].as_u64().unwrap_or(MAX_ATTEMPTS),
        })
    }

    fn to_json(&self) -> Value {
        let mut entry = json!({
            "path": text_of(&self.path),
            "error": self.error,
            "tree": self.tree,
            "attempts": self.attempts,
        });
        // A name the text can't spell (not UTF-8): its own bytes too, so
        // the retry finds that file, not the readable spelling.
        if let Some(native) = native_hex(&self.path) {
            entry["nativePath"] = json!(native);
        }
        entry
    }

    /// A later start tries it again.
    fn retried(&self) -> bool {
        !self.tree.is_empty() && self.attempts < MAX_ATTEMPTS
    }
}

/// What a linked folder copied instead of linked may still take.
struct Budget {
    /// Entries: files and folders.
    files: u64,
    bytes: u64,
    /// It had more: the copy is dropped.
    over: bool,
}

/// One migration's progress.
struct Run {
    home: PathBuf,
    copied: Vec<PathBuf>,
    failed: Vec<Failure>,
    /// Failures of an earlier run no longer retried: kept in the marker,
    /// not reported again.
    given_up: Vec<Failure>,
    /// What was left out on purpose, and what an earlier run left out
    /// (kept in the marker, not reported again).
    skipped: Vec<(PathBuf, String)>,
    skipped_before: Vec<Value>,
    /// While a linked folder is copied instead of linked: what it may
    /// still copy.
    budget: Option<Budget>,
    /// What is being copied, and which attempt this is, for the failures.
    tree: &'static str,
    attempts: u64,
    /// Suffix of the temporary names: plain under the lock, with the
    /// process id and a per-process count without one, so two runs (in two
    /// processes, or two in one) never write the same file.
    partial: String,
    /// Folders that gained an entry, flushed before the marker.
    dirs: BTreeSet<PathBuf>,
    /// Whether the home copied was set up ([`set_up`]), as it was then;
    /// `None` while unknown (its files could not be read).
    set_up: Option<bool>,
    /// Folders it created that an entry under failed, kept their owner's
    /// only (`0700`) for the retry, and the source folder whose permission
    /// bits they get once nothing under it is retried any more.
    private: Vec<(PathBuf, PathBuf)>,
    /// While the older config folder is copied: it, and the current config
    /// folder whose entries take precedence ([`Run::deferred`]).
    defer: Option<(PathBuf, PathBuf)>,
}

impl Run {
    fn new(home: &Path, locked: bool) -> Self {
        Self {
            home: home.to_path_buf(),
            copied: Vec::new(),
            failed: Vec::new(),
            given_up: Vec::new(),
            skipped: Vec::new(),
            skipped_before: Vec::new(),
            budget: None,
            tree: "",
            attempts: 1,
            partial: match locked {
                true => PARTIAL.to_string(),
                false => unique_suffix(),
            },
            dirs: BTreeSet::new(),
            set_up: None,
            private: Vec::new(),
            defer: None,
        }
    }

    /// While the older config folder is copied: whether `source` (in it)
    /// waits, recorded as failed so a later start tries it again, because
    /// the current config folder's copy of the same entry (or of a folder
    /// it lies in) failed and is retried: a passing error there never lets
    /// the older value take its place.
    fn deferred(&mut self, source: &Path) -> bool {
        let Some((legacy, config)) = &self.defer else {
            return false;
        };
        let Ok(rest) = source.strip_prefix(legacy) else {
            return false;
        };
        let current = config.join(rest);
        let waits = (self.failed.iter()).any(|f| {
            f.tree == CONFIG_TREE && f.retried() && starts_with_any_case(&current, &f.path)
        });
        if waits {
            self.fail(
                source,
                "waits for the current config folder's copy of it, which failed",
            );
        }
        waits
    }

    fn fail(&mut self, path: &Path, error: impl std::fmt::Display) {
        self.failed.push(Failure {
            path: path.to_path_buf(),
            error: error.to_string(),
            tree: self.tree.to_string(),
            attempts: self.attempts,
        });
    }

    fn skip(&mut self, path: &Path, why: impl std::fmt::Display) {
        self.skipped.push((path.to_path_buf(), why.to_string()));
    }

    /// Bring `from`'s setup record into `to`'s launcher config.
    fn provisioned(&mut self, from: &HomeLayout, to: &HomeLayout) {
        match copy_provisioned(from, to) {
            Ok(true) => self.wrote(&to.launcher_config),
            Ok(false) => {}
            Err(error) => self.fail(&from.launcher_config, error),
        }
    }

    /// Try again what an ended run (`marker`) could not copy, from the home
    /// it names, with the rules it used: each entry until it copies, its
    /// source is gone, or [`MAX_ATTEMPTS`] runs tried it. Only what is still
    /// missing is written; the marker is rewritten with what still fails.
    /// A failure it can't map back to what it was copying (a path outside
    /// that tree, no older config folder to take it from, an unknown tree)
    /// stays in the marker as it was, no longer retried.
    fn retry(mut self, to: &HomeLayout, marker: &Value) -> io::Result<Migration> {
        let path = |key: &str| marker_path(marker, key).unwrap_or_default();
        let from = HomeLayout {
            agent: path("agent"),
            config: path("config"),
            launcher_config: path("launcherConfig"),
        };
        let skip_config = config_skip(&from);
        let legacy = from.agent.parent().map(|parent| parent.join("gentle-ai"));
        self.skipped_before = marker["skipped"].as_array().cloned().unwrap_or_default();
        self.private = (marker["private"].as_array().into_iter().flatten())
            .filter_map(|dir| Some((marker_path(dir, "path")?, marker_path(dir, "source")?)))
            .collect();
        // Once read, what that home was then; else (unknown, or a marker
        // from before it was recorded) read now, while it is there.
        self.set_up = match marker["setUp"].as_bool() {
            Some(set_up) => Some(set_up),
            None if from.agent.is_dir() => set_up(&from),
            None => None,
        };
        let failed = marker["failed"].as_array().cloned().unwrap_or_default();
        for mut failure in failed.iter().filter_map(Failure::of) {
            if !failure.retried() {
                self.given_up.push(failure);
                continue;
            }
            match failure.path.symlink_metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                _ => {}
            }
            self.attempts = failure.attempts + 1;
            let source = failure.path.as_path();
            let retried = match failure.tree.as_str() {
                AGENT_TREE => {
                    self.tree = AGENT_TREE;
                    self.retry_in(&from.agent, &to.agent, source, &agent_skip)
                }
                CONFIG_TREE => {
                    self.tree = CONFIG_TREE;
                    self.retry_in(&from.config, &to.config, source, &skip_config)
                }
                LEGACY_TREE => {
                    self.tree = LEGACY_TREE;
                    self.defer = legacy.clone().map(|legacy| (legacy, from.config.clone()));
                    let retried = legacy.as_ref().is_some_and(|legacy| {
                        self.retry_in(legacy, &to.config, source, &skip_config)
                    });
                    self.defer = None;
                    retried
                }
                SETUP_TREE => {
                    self.tree = SETUP_TREE;
                    self.provisioned(&from, to);
                    true
                }
                _ => false,
            };
            if !retried {
                failure.attempts = MAX_ATTEMPTS;
                self.given_up.push(failure);
            }
        }
        let mut migration = self.finish(&from, to)?;
        migration.already_done = true;
        Ok(migration)
    }

    /// Copy again `source`, an entry of the tree `root` (copied to `to`)
    /// that failed: a folder's missing entries, or the entry when missing.
    /// What it can't copy is recorded again (failed, or left out when the
    /// new home now has something else where a folder goes); false when
    /// `source` is not in `root`.
    fn retry_in(
        &mut self,
        root: &Path,
        to: &Path,
        source: &Path,
        skip: &dyn Fn(usize, &str) -> bool,
    ) -> bool {
        let Ok(rest) = source.strip_prefix(root) else {
            return false;
        };
        // The tree's root (it couldn't be reached): copied as the first
        // pass copies it, its entries into the new home's folder, also
        // through a link to it.
        if rest.as_os_str().is_empty() {
            self.copy_tree(root, to, skip);
            return true;
        }
        // Only read inside the old home: a folder on the way to `source`
        // that became a link (or a file) since is never gone through.
        if let Some(parent) = source.parent()
            && let Some(link) = not_a_folder_on_the_way(root, parent)
        {
            self.skip(
                source,
                format!(
                    "the old home has a link or a file at {} on the way to it",
                    link.display()
                ),
            );
            return true;
        }
        if self.deferred(source) {
            return true;
        }
        let dest = to.join(rest);
        // A folder of the new home on the way (below `to`, or `to` itself
        // when it is no folder even through a link) that became a link or
        // a file since: never written through.
        if let Some(parent) = dest.parent()
            && let Some(blocked) =
                not_a_folder_root(to).or_else(|| not_a_folder_on_the_way(to, parent))
        {
            self.skip(
                source,
                format!(
                    "the new home has a link or a file at {} on the way to it",
                    blocked.display()
                ),
            );
            return true;
        }
        let kind = match source.symlink_metadata() {
            Ok(meta) => meta.file_type(),
            Err(error) => {
                self.fail(source, error);
                return true;
            }
        };
        let missing = dest.symlink_metadata().is_err();
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent = dest.parent().unwrap_or(to);
        if kind.is_symlink() {
            if missing {
                self.copy_link(root, source, parent, &dest, &name);
            }
        } else if kind.is_dir() {
            // The destination root itself is gone through when a link.
            let folder = match rest.as_os_str().is_empty() {
                true => dest.metadata(),
                false => dest.symlink_metadata(),
            };
            if missing || folder.is_ok_and(|m| m.is_dir()) {
                self.copy_missing(root, source, &dest, rest.components().count(), skip);
            } else {
                self.skip(
                    source,
                    "the new home has a file or a link where this folder goes",
                );
            }
        } else if kind.is_file() {
            if missing {
                self.copy_file(source, parent, &dest, &name);
            }
        } else if missing {
            self.skip(source, "not a file, folder or link (a socket or a pipe)");
        }
        true
    }

    /// `path` was written: its folder (and the ones created for it) get
    /// flushed.
    fn wrote(&mut self, path: &Path) {
        self.copied.push(path.to_path_buf());
        if let Some(dir) = path.parent() {
            self.dirs.insert(dir.to_path_buf());
            let home = self.home.clone();
            self.dirs.extend(
                dir.ancestors()
                    .skip(1)
                    .take_while(|a| a.starts_with(&home))
                    .map(Path::to_path_buf),
            );
        }
    }

    /// Copy what `to` lacks from the folder `root` (when there is one; one
    /// that can't be reached is a failure, retried, not one that isn't
    /// there).
    fn copy_tree(&mut self, root: &Path, to: &Path, skip: &dyn Fn(usize, &str) -> bool) {
        match root.metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return;
            }
            Err(error) => return self.fail(root, error),
        }
        if self.deferred(root) {
            return;
        }
        if let Some(blocked) = not_a_folder_root(to) {
            return self.skip(
                root,
                format!(
                    "the new home has a link or a file at {} where this folder goes",
                    blocked.display()
                ),
            );
        }
        self.copy_missing(root, root, to, 0, skip);
    }

    /// Copy every entry of `from` that `to` doesn't have, recursively, each
    /// file under a temporary name renamed into place and each link as a
    /// link (never followed). Temporary files and what `skip(depth, name)`
    /// names are left out; an entry that fails is recorded and skipped.
    fn copy_missing(
        &mut self,
        root: &Path,
        from: &Path,
        to: &Path,
        depth: usize,
        skip: &dyn Fn(usize, &str) -> bool,
    ) {
        if depth > MAX_DEPTH {
            return self.skip(from, format!("deeper than {MAX_DEPTH} folders"));
        }
        let entries = match std::fs::read_dir(from) {
            Ok(entries) => entries,
            Err(error) => return self.fail(from, error),
        };
        // A folder this creates gets the source's permission bits once its
        // entries are in (until then its owner can write it): a private
        // `sessions/` stays private whatever the umask. Not when an entry
        // under it failed: it stays its owner's only, writable for the
        // later start that retries that entry.
        let failures = self.failed.len();
        let created = match to.symlink_metadata() {
            // Flushed again: a run that stopped before its marker (a flush
            // that failed) may have left it unflushed.
            Ok(_) => {
                self.dirs.insert(to.to_path_buf());
                None
            }
            Err(_) => match self.create_dir(to) {
                Ok(()) => from.metadata().ok().map(|meta| meta.permissions()),
                Err(error) => return self.fail(from, error),
            },
        };
        for entry in entries {
            // A linked folder copied instead that turned out too big.
            if self.budget.as_ref().is_some_and(|budget| budget.over) {
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.fail(from, error);
                    continue;
                }
            };
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if text.ends_with(PARTIAL) || skip(depth, &text) {
                continue;
            }
            let (source, dest) = (entry.path(), to.join(&name));
            if self.deferred(&source) {
                continue;
            }
            // Not followed: a link's own type (a junction is one on Windows).
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    self.fail(&source, error);
                    continue;
                }
            };
            let missing = dest.symlink_metadata().is_err();
            if kind.is_symlink() {
                if missing {
                    self.copy_link(root, &source, to, &dest, &text);
                }
            } else if kind.is_dir() {
                // Something else where the folder goes (a file, a link the
                // user made): never written through.
                if missing || dest.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    // A linked folder copied instead pays for its folders
                    // too, not only its files.
                    if let Some(budget) = &mut self.budget {
                        match budget.files.checked_sub(1) {
                            Some(left) => budget.files = left,
                            None => {
                                budget.over = true;
                                break;
                            }
                        }
                    }
                    self.copy_missing(root, &source, &dest, depth + 1, skip);
                }
            } else if kind.is_file() {
                if missing {
                    self.copy_file(&source, to, &dest, &text);
                }
            } else if missing {
                self.skip(&source, "not a file, folder or link (a socket or a pipe)");
            }
        }
        if let Some(permissions) = created {
            match self.failed.len() == failures {
                true => keep_permissions(to, permissions),
                false => self.private.push((to.to_path_buf(), from.to_path_buf())),
            }
        }
    }

    /// Create the folder `to` (and what it lies in), writable by its owner
    /// only until its entries are in.
    fn create_dir(&mut self, to: &Path) -> io::Result<()> {
        std::fs::create_dir_all(to)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o700))?;
        }
        if let Some(parent) = to.parent() {
            self.dirs.insert(parent.to_path_buf());
        }
        Ok(())
    }

    fn copy_file(&mut self, source: &Path, to: &Path, dest: &Path, name: &str) {
        if let Some(budget) = &mut self.budget {
            let size = source.metadata().map(|meta| meta.len()).unwrap_or(0);
            if budget.over || budget.files == 0 || size > budget.bytes {
                budget.over = true;
                return;
            }
            budget.files -= 1;
            budget.bytes -= size;
        }
        if let Err(error) = std::fs::create_dir_all(to) {
            return self.fail(source, error);
        }
        let partial = to.join(format!("{name}{}", self.partial));
        // A link or a file a cut-off run left under the temporary name:
        // never written through (the copy would follow the link).
        if partial.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(&partial).or_else(|_| std::fs::remove_dir(&partial));
        }
        // `fs::copy` keeps the permission bits (0600 sign-ins stay private).
        let copied = std::fs::copy(source, &partial)
            .and_then(|_| sync_file(&partial))
            .and_then(|()| publish(&partial, dest));
        match copied {
            Ok(true) => self.wrote(dest),
            // Another writer's, put there first: kept.
            Ok(false) => {}
            Err(error) => {
                let _ = std::fs::remove_file(&partial);
                self.fail(source, error);
            }
        }
    }

    fn copy_link(&mut self, root: &Path, source: &Path, to: &Path, dest: &Path, name: &str) {
        let target = match std::fs::read_link(source) {
            Ok(target) => relinked(root, source, target),
            Err(error) => return self.fail(source, error),
        };
        if let Err(error) = std::fs::create_dir_all(to) {
            return self.fail(source, error);
        }
        // Created at its own name (a link is whole or absent), and never
        // over what is there: another writer's, put there first, is kept.
        match create_link(source, &target, dest) {
            Ok(()) => self.wrote(dest),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                let partial = to.join(format!("{name}{}", self.partial));
                if self.budget.is_some() {
                    // Inside a linked folder copied instead: its own links
                    // are never followed.
                    self.skip(
                        source,
                        format!("a link the system refused to create: {error}"),
                    );
                } else if source.metadata().is_ok_and(|meta| meta.is_dir()) {
                    self.copy_linked_folder(source, &partial, dest, &error);
                } else {
                    self.fail(source, error);
                }
            }
        }
    }

    /// The system refused to recreate `source`, a link to a folder (Windows
    /// without Developer Mode): copy that folder's content to `dest` instead,
    /// through `partial` (renamed into place once complete, unless another
    /// writer put something there first), not following the links inside
    /// it, and at most [`LINK_COPY_FILES`] files and folders and
    /// [`LINK_COPY_BYTES`]; a larger folder is left out. Either way it is
    /// recorded in `skipped`.
    fn copy_linked_folder(
        &mut self,
        source: &Path,
        partial: &Path,
        dest: &Path,
        refused: &io::Error,
    ) {
        // What a cut-off run left under the temporary name: only its copy.
        if partial.symlink_metadata().is_ok() {
            let _ = std::fs::remove_dir_all(partial);
        }
        let before = (self.copied.len(), self.failed.len(), self.skipped.len());
        self.budget = Some(Budget {
            files: LINK_COPY_FILES,
            bytes: LINK_COPY_BYTES,
            over: false,
        });
        self.copy_missing(source, source, partial, 0, &|_, _| false);
        let over = self.budget.take().is_some_and(|budget| budget.over);
        let placed = match over {
            true => Err(None),
            // Another writer's, put there first: kept.
            false if dest.symlink_metadata().is_ok() => {
                Err(Some(io::Error::from(io::ErrorKind::AlreadyExists)))
            }
            false => std::fs::rename(partial, dest).map_err(Some),
        };
        // The folders filled under `partial` are flushed where they end up
        // (or not at all, once it is removed).
        let filled: Vec<PathBuf> = self
            .dirs
            .iter()
            .filter(|dir| dir.starts_with(partial))
            .cloned()
            .collect();
        for dir in filled {
            self.dirs.remove(&dir);
            if placed.is_ok()
                && let Ok(rest) = dir.strip_prefix(partial)
            {
                self.dirs.insert(dest.join(rest));
            }
        }
        self.private
            .retain_mut(|(dir, _)| match dir.strip_prefix(partial) {
                Ok(rest) if placed.is_ok() => {
                    *dir = dest.join(rest);
                    true
                }
                Ok(_) => false,
                Err(_) => true,
            });
        match placed {
            Ok(()) => {
                for copied in &mut self.copied[before.0..] {
                    if let Ok(rest) = copied.strip_prefix(partial) {
                        *copied = dest.join(rest);
                    }
                }
                if let Some(parent) = dest.parent() {
                    self.dirs.insert(parent.to_path_buf());
                }
                self.skip(
                    source,
                    format!("a link the system refused to create ({refused}): the folder it names was copied instead"),
                );
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(partial);
                self.copied.truncate(before.0);
                self.failed.truncate(before.1);
                self.skipped.truncate(before.2);
                match error {
                    Some(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Some(error) => self.fail(source, error),
                    None => self.skip(
                        source,
                        format!(
                            "a link the system refused to create ({refused}), to a folder of more than {LINK_COPY_FILES} files and folders or {} MiB",
                            LINK_COPY_BYTES >> 20
                        ),
                    ),
                }
            }
        }
    }

    /// Flush the folders that changed, give the folders kept private the
    /// source's permission bits once nothing under them is retried any
    /// more, then write the marker (last) and report. A folder that can't
    /// be flushed leaves no marker: the next start runs it again.
    fn finish(mut self, from: &HomeLayout, to: &HomeLayout) -> io::Result<Migration> {
        for dir in &self.dirs {
            sync_dir(dir)?;
        }
        let failed = &self.failed;
        // The destination root a kept folder lies in (a link the user made
        // there is gone through), else the new home.
        let root_of = |dir: &Path| {
            [&to.agent, &to.config]
                .into_iter()
                .filter(|root| dir.starts_with(root))
                .max_by_key(|root| root.components().count())
                .unwrap_or(&self.home)
                .clone()
        };
        self.private.retain(|(dir, source)| {
            if failed
                .iter()
                .any(|f| f.retried() && f.path.starts_with(source))
            {
                return true;
            }
            // Gone from the old home: it stays private. Never through a
            // link (or a file) that took its place or a folder's above it
            // below its destination root.
            let root = root_of(dir);
            if let Ok(meta) = source.metadata()
                && not_a_folder_root(&root).is_none()
                && not_a_folder_on_the_way(&root, dir).is_none()
            {
                keep_permissions(dir, meta.permissions());
            }
            false
        });
        let private: Vec<Value> = (self.private.iter())
            .map(|(dir, source)| with_paths(json!({}), &[("path", dir), ("source", source)]))
            .collect();
        let failed: Vec<Value> = self
            .given_up
            .iter()
            .chain(&self.failed)
            .map(Failure::to_json)
            .collect();
        let skipped: Vec<Value> = self
            .skipped_before
            .iter()
            .cloned()
            .chain(
                self.skipped
                    .iter()
                    .map(|(path, why)| json!({"path": text_of(path), "why": why})),
            )
            .collect();
        let marker = with_paths(
            json!({
                "failed": failed,
                "skipped": skipped,
                "setUp": self.set_up,
                "private": private,
            }),
            &[
                ("agent", &from.agent),
                ("config", &from.config),
                ("launcherConfig", &from.launcher_config),
            ],
        );
        write_atomically(&self.home.join(MARKER), marker.to_string().as_bytes())?;
        // The marker is in place; flushing its folder is best effort.
        let _ = sync_dir(&self.home);
        Ok(Migration {
            copied: self.copied,
            failed: self
                .failed
                .into_iter()
                .map(|failure| (failure.path, failure.error))
                .collect(),
            skipped: self.skipped,
            already_done: false,
        })
    }
}

/// Give a folder the source's permission bits (Unix; Windows folders have
/// none that matter here).
fn keep_permissions(dir: &Path, permissions: std::fs::Permissions) {
    #[cfg(unix)]
    let _ = std::fs::set_permissions(dir, permissions);
    #[cfg(not(unix))]
    let _ = (dir, permissions);
}

/// The target a link copied from `source` (under `root`) gets: unchanged
/// when absolute or when, relative, it never goes above `root` on its way
/// (it then names the copy); else the link's own folder joined with it,
/// component by component, so the system resolves it as it did the
/// original (a link on its way followed before a `..` after it) and it
/// still names the same place.
fn relinked(root: &Path, source: &Path, target: PathBuf) -> PathBuf {
    if target.is_absolute() {
        return target;
    }
    let base = source.parent().unwrap_or(root);
    let mut depth = base
        .strip_prefix(root)
        .map_or(0, |rest| rest.components().count());
    let inside = target.components().all(|component| match component {
        Component::CurDir => true,
        Component::ParentDir => depth.checked_sub(1).map(|up| depth = up).is_some(),
        Component::Normal(_) => {
            depth += 1;
            true
        }
        Component::RootDir | Component::Prefix(_) => false,
    });
    // Anchored where the process is: a relative home's base would name a
    // place from the new link's own folder instead.
    match inside {
        true => target,
        false => std::path::absolute(base)
            .unwrap_or_else(|_| base.to_path_buf())
            .join(target),
    }
}

#[cfg(test)]
thread_local! {
    /// The tests' stand-in for a system that refuses links.
    static REFUSE_LINKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`make_link`], or (tests) the refusal of a system without the right.
fn create_link(source: &Path, target: &Path, at: &Path) -> io::Result<()> {
    #[cfg(test)]
    if REFUSE_LINKS.get() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a required privilege is not held by the client",
        ));
    }
    make_link(source, target, at)
}

/// A link at `at` naming `target`, of the same kind as `source` (a file or
/// a folder link on Windows; a junction becomes a folder link).
#[cfg(unix)]
fn make_link(_source: &Path, target: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(windows)]
fn make_link(source: &Path, target: &Path, at: &Path) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;
    let folder = std::fs::symlink_metadata(source)?
        .file_type()
        .is_symlink_dir();
    match folder {
        true => std::os::windows::fs::symlink_dir(target, at),
        false => std::os::windows::fs::symlink_file(target, at),
    }
}

#[cfg(not(any(unix, windows)))]
fn make_link(_source: &Path, _target: &Path, _at: &Path) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Flush a written file to disk. Windows flushes only through a writable
/// handle, which a read-only copy refuses: best effort there.
fn sync_file(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if let Ok(file) = File::options().write(true).open(path) {
            let _ = file.sync_all();
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        File::open(path)?.sync_all()
    }
}

/// Flush a folder's entries. Nothing to do where there is nothing this can
/// flush: a folder gone since (a staged copy removed), one its own bits
/// keep from being opened, a file system that can't flush folders
/// (`EINVAL`), or Windows, which can't open a folder as a file and commits
/// renames itself.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(not(windows))]
    {
        let dir = match File::open(dir) {
            Ok(dir) => dir,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        match dir.sync_all() {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
                ) =>
            {
                Ok(())
            }
            flushed => flushed,
        }
    }
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(())
    }
}

/// The first of the folders strictly below `top` on the way to `path`
/// (included) that is a link or anything but a folder: what the migration
/// never writes through. Missing ones are fine (they are created). `top`
/// itself is not checked here: see [`not_a_folder_root`].
fn not_a_folder_on_the_way(top: &Path, path: &Path) -> Option<PathBuf> {
    let way: Vec<&Path> = path
        .ancestors()
        .take_while(|a| a.starts_with(top) && *a != top)
        .collect();
    way.into_iter()
        .rev()
        .find(|dir| dir.symlink_metadata().is_ok_and(|meta| !meta.is_dir()))
        .map(Path::to_path_buf)
}

/// `root`, a destination root of the new home, when something is there
/// that is no folder even through a link (a file, a dangling link, a link
/// to a file). A link to a folder is fine: a user who moved that folder
/// elsewhere gets it filled through the link. Missing is fine (created).
fn not_a_folder_root(root: &Path) -> Option<PathBuf> {
    (root.symlink_metadata().is_ok() && !root.metadata().is_ok_and(|meta| meta.is_dir()))
        .then(|| root.to_path_buf())
}

/// Put the finished `partial` at `dest` unless something is there already
/// (another process's copy, or the user's): true when placed, and `partial`
/// is gone either way. A hard link refuses a name that exists, atomically;
/// where the file system has none, the name is checked first.
fn publish(partial: &Path, dest: &Path) -> io::Result<bool> {
    let placed = match std::fs::hard_link(partial, dest) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(_) if dest.symlink_metadata().is_ok() => false,
        Err(_) => return std::fs::rename(partial, dest).map(|()| true),
    };
    let _ = std::fs::remove_file(partial);
    Ok(placed)
}

/// A path the marker's text can't spell (not UTF-8), as the hex of its
/// native bytes (Unix) or UTF-16 units (Windows).
fn native_hex(path: &Path) -> Option<String> {
    if path.to_str().is_some() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let units = path.as_os_str().encode_wide();
        Some(units.map(|unit| format!("{unit:04x}")).collect())
    }
    #[cfg(not(any(unix, windows)))]
    None
}

/// [`native_hex`] back to the path.
fn from_native_hex(hex: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    const WIDTH: usize = 2;
    #[cfg(not(unix))]
    const WIDTH: usize = 4;
    if !hex.is_ascii() || !hex.len().is_multiple_of(WIDTH) {
        return None;
    }
    let units = (0..hex.len())
        .step_by(WIDTH)
        .map(|at| u16::from_str_radix(&hex[at..at + WIDTH], 16).ok());
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bytes: Option<Vec<u8>> = units.map(|unit| unit.map(|u| u as u8)).collect();
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes?)))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let wide: Option<Vec<u16>> = units.collect();
        Some(PathBuf::from(std::ffi::OsString::from_wide(&wide?)))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = units;
        None
    }
}

/// Node's `realpath` of a home, as the launcher keys `provisioned`.
fn home_key(dir: &Path) -> String {
    dunce::canonicalize(dir)
        .unwrap_or_else(|_| dunce::simplified(dir).to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Put `from`'s `provisioned` record into `to`'s launcher config under the
/// new agent dir's key, when it has none: true when written. A new config
/// that isn't a JSON object is left alone; an old one that is missing or
/// isn't JSON has no record, one that can't be read is an error.
fn copy_provisioned(from: &HomeLayout, to: &HomeLayout) -> io::Result<bool> {
    let source = match std::fs::read(&from.launcher_config) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(source) => source,
            Err(_) => return Ok(false),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let keys = [
        home_key(&from.agent),
        dunce::simplified(&from.agent)
            .to_string_lossy()
            .into_owned(),
    ];
    let Some(entry) = keys
        .iter()
        .find_map(|key| source.get("provisioned")?.get(key))
        .filter(|entry| entry.is_object())
        .cloned()
    else {
        return Ok(false);
    };
    let mut config = match std::fs::read(&to.launcher_config) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(config)) => config,
            _ => return Ok(false),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(error) => return Err(error),
    };
    std::fs::create_dir_all(&to.agent)?;
    let key = home_key(&to.agent);
    let provisioned = config
        .entry("provisioned")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(provisioned) = provisioned.as_object_mut() else {
        return Ok(false);
    };
    if provisioned.contains_key(&key) {
        return Ok(false);
    }
    provisioned.insert(key, entry);
    let text = serde_json::to_string_pretty(&Value::Object(config))?;
    write_atomically(&to.launcher_config, format!("{text}\n").as_bytes())?;
    Ok(true)
}

/// A temporary-name suffix no other run uses: this process's id and a
/// count, ending in [`PARTIAL`] (which every copy skips).
fn unique_suffix() -> String {
    static RUNS: AtomicU64 = AtomicU64::new(0);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    format!(".{}-{run}{PARTIAL}", std::process::id())
}

/// The temporary file [`write_atomically`] writes `path` through.
fn partial_name(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{name}{}", unique_suffix()))
}

/// Write `path` through a temporary file, flushed and renamed over it; a
/// failure leaves no temporary file behind.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = partial_name(path);
    let written = std::fs::write(&partial, bytes)
        .and_then(|()| sync_file(&partial))
        .and_then(|()| std::fs::rename(&partial, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

/// The conversation a restored tab resumes (`--session <path>`): its copy in
/// the embedded Shell's home when `path` is in the sessions folder of the
/// home it was migrated from and the copy exists; else `path`. The
/// migration is run (or waited for) first, so a tab built before it ended
/// never resumes the old copy while the new one is on its way.
pub fn migrated_session(path: &Path) -> PathBuf {
    match embedded_layout() {
        Some(to) => migrated_session_from(&crate::home::previous_layout(), &to, path),
        None => path.to_path_buf(),
    }
}

/// [`migrated_session`] from the home `from` into `to`.
pub fn migrated_session_from(from: &HomeLayout, to: &HomeLayout, path: &Path) -> PathBuf {
    if let Err(error) = reported(migrate(from, to, LOCK_WAIT, false)) {
        eprintln!("could not copy the previous Gentle Shell home: {error}");
    }
    migrated_session_in(to, path)
}

/// The agent dir the home `to` was filled from, once its migration ended
/// (whether or not that home existed).
pub fn migrated_from(to: &HomeLayout) -> Option<PathBuf> {
    let marker = read_json(&to.launcher_config.parent()?.join(MARKER))?;
    marker_path(&marker, "agent")
}

/// Whether the home `to` was filled from one set up then (its settings
/// listed gentle-engram, or it had a setup record), as its migration
/// recorded it: the previous home is never read again here (it may be gone
/// or changed since). Unknown says no: a marker written before that was
/// recorded, or a run that couldn't read the old settings or launcher
/// config, until a later start reads them (while that home is there; see
/// the retries in the module docs).
pub fn migrated_set_up(to: &HomeLayout) -> bool {
    let marker = to.launcher_config.parent().map(|home| home.join(MARKER));
    marker
        .and_then(|marker| read_json(&marker))
        .is_some_and(|m| m["setUp"] == true)
}

/// [`migrated_set_up`] for the embedded Gentle Shell's home, when it is
/// the one chosen.
pub fn embedded_migrated_set_up() -> bool {
    embedded_layout().is_some_and(|to| migrated_set_up(&to))
}

/// Append to `copy`, a conversation's copy, the complete lines its source
/// gained since it was copied (a tab resumed the source while the
/// migration ran elsewhere, or the user's own `gentle-shell` went on with
/// it): only when `copy` is exactly how `source` begins, so nothing the copy
/// has is ever lost or reordered. A line still being written stays out.
/// Appending (no rename) keeps the copy's own file and permission bits, and
/// a cut-off append still begins `source`, so the next resume completes it.
/// When there is nothing to append (the copy went on by itself, or no new
/// line is complete), that is remembered for the process with both files'
/// sizes and modification times, so later resumes don't read both whole
/// again until one of them changes. One at a time across the app and the
/// server: both files are read and the copy appended to under `lock` (a
/// file in the new home), so two resumes never append the same turns.
fn catch_up(lock: &Path, source: &Path, copy: &Path) -> io::Result<()> {
    use std::io::Write;
    let (Ok(old), Ok(new)) = (source.metadata(), copy.metadata()) else {
        return Ok(());
    };
    if old.len() <= new.len() {
        return Ok(());
    }
    let key = (source.to_path_buf(), copy.to_path_buf());
    let stamps = (stamp(&old), stamp(&new));
    let settled = || {
        SETTLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), stamps);
    };
    if SETTLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .is_some_and(|known| *known == stamps)
    {
        return Ok(());
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)?;
    // Held until `lock` drops, at the end of this function.
    acquire(&lock, LOCK_WAIT)?;
    let (old, new) = (std::fs::read(source)?, std::fs::read(copy)?);
    let Some(end) = old.iter().rposition(|&byte| byte == b'\n') else {
        settled();
        return Ok(());
    };
    let complete = &old[..=end];
    if complete.len() <= new.len() || !complete.starts_with(&new) {
        settled();
        return Ok(());
    }
    let mut file = File::options().append(true).open(copy)?;
    file.write_all(&complete[new.len()..])?;
    file.sync_all()
}

/// A file's size and modification time.
type Stamp = (u64, Option<SystemTime>);

fn stamp(meta: &std::fs::Metadata) -> Stamp {
    (meta.len(), meta.modified().ok())
}

/// The conversations (old file, copy) [`catch_up`] found nothing to append
/// to, with both stamps then.
static SETTLED: Mutex<BTreeMap<(PathBuf, PathBuf), (Stamp, Stamp)>> = Mutex::new(BTreeMap::new());

/// [`migrated_session`] for the home `to`.
pub fn migrated_session_in(to: &HomeLayout, path: &Path) -> PathBuf {
    let Some(agent) = migrated_from(to) else {
        return path.to_path_buf();
    };
    let old = agent.join("sessions");
    let new = to.agent.join("sessions");
    let olds = [Some(old.clone()), dunce::canonicalize(&old).ok()];
    let paths = [Some(path.to_path_buf()), dunce::canonicalize(path).ok()];
    for base in olds.iter().flatten() {
        for candidate in paths.iter().flatten() {
            if let Ok(rest) = candidate.strip_prefix(base) {
                let copy = new.join(rest);
                if copy.is_file() {
                    // Never appended to through a link the user put there
                    // (the copy, or a folder on its way below the agent
                    // folder, which may itself be one).
                    let linked = !copy.symlink_metadata().is_ok_and(|meta| meta.is_file())
                        || copy
                            .parent()
                            .is_some_and(|dir| not_a_folder_on_the_way(&to.agent, dir).is_some());
                    if linked {
                        return copy;
                    }
                    // A copy that can't be brought up to date isn't resumed
                    // short of turns: this resume opens the old file, and
                    // the next one tries again.
                    let lock = to.launcher_config.with_file_name(CATCH_UP_LOCK);
                    if let Err(error) = catch_up(&lock, candidate, &copy) {
                        eprintln!(
                            "could not bring {} up to date from the previous Gentle Shell home: {error}",
                            copy.display()
                        );
                        return path.to_path_buf();
                    }
                    return copy;
                }
            }
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two runs in one process without the lock (a file system that can't
    /// lock) never write the same temporary file, and the copy skips both.
    #[test]
    fn unlocked_runs_in_one_process_get_their_own_temporary_names() {
        let home = Path::new("home");
        let (a, b) = (Run::new(home, false), Run::new(home, false));
        assert_ne!(a.partial, b.partial);
        assert!(a.partial.ends_with(PARTIAL) && b.partial.ends_with(PARTIAL));
        assert!(a.partial.contains(&std::process::id().to_string()));
        let (a, b) = (
            partial_name(Path::new("config.json")),
            partial_name(Path::new("config.json")),
        );
        assert_ne!(a, b);
        assert!(a.to_string_lossy().ends_with(PARTIAL));
    }

    #[cfg(unix)]
    /// A fresh folder of its own under the system temp folder.
    struct Scratch(PathBuf);

    #[cfg(unix)]
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("pi-rpc-migrate-unit-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn layout(&self, home: &str) -> HomeLayout {
            let home = self.0.join(home);
            HomeLayout {
                agent: home.join("agent"),
                config: home.join("gentle-ai"),
                launcher_config: home.join("config.json"),
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Where the system refuses links (Windows without Developer Mode), a
    /// linked folder (a skill in a working repository) is copied instead,
    /// without following the links inside it, and only up to a size: a
    /// larger one is left out. Both are recorded; nothing is half there.
    #[cfg(unix)]
    #[test]
    fn a_folder_link_the_system_refuses_is_copied_instead() {
        use std::os::unix::fs::symlink;
        let scratch = Scratch::new("refused-links");
        let (old, new) = (scratch.layout("old"), scratch.layout("new"));
        let repo = scratch.0.join("repo");
        write(&repo.join("SKILL.md"), "skill");
        write(&repo.join("docs/a.md"), "a");
        symlink("SKILL.md", repo.join("alias.md")).unwrap();
        let huge = scratch.0.join("huge");
        for i in 0..=LINK_COPY_FILES {
            write(&huge.join(format!("f{i}")), "x");
        }
        std::fs::create_dir_all(old.agent.join("skills")).unwrap();
        symlink(&repo, old.agent.join("skills/mine")).unwrap();
        symlink(&huge, old.agent.join("skills/huge")).unwrap();
        write(&old.agent.join("prompts/base.md"), "base");
        symlink("base.md", old.agent.join("prompts/alias.md")).unwrap();

        REFUSE_LINKS.set(true);
        let migration = migrate_home(&old, &new);
        REFUSE_LINKS.set(false);
        let migration = migration.unwrap();

        let mine = new.agent.join("skills/mine");
        assert!(mine.symlink_metadata().unwrap().is_dir());
        assert_eq!(
            std::fs::read_to_string(mine.join("SKILL.md")).unwrap(),
            "skill"
        );
        assert_eq!(
            std::fs::read_to_string(mine.join("docs/a.md")).unwrap(),
            "a"
        );
        assert!(migration.copied.contains(&mine.join("SKILL.md")));
        // The link inside is never followed.
        assert!(mine.join("alias.md").symlink_metadata().is_err());
        let skipped = |path: &Path| migration.skipped.iter().any(|(p, _)| p == path);
        assert!(
            skipped(&old.agent.join("skills/mine")),
            "{:?}",
            migration.skipped
        );
        assert!(skipped(&old.agent.join("skills/mine/alias.md")));
        // Too big: left out whole, with no temporary folder behind.
        assert!(new.agent.join("skills/huge").symlink_metadata().is_err());
        assert!(skipped(&old.agent.join("skills/huge")));
        assert!(
            !migration
                .copied
                .iter()
                .any(|p| p.to_string_lossy().contains("huge"))
        );
        let left: Vec<_> = std::fs::read_dir(new.agent.join("skills"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["mine"]);
        // A file link can't be copied that way: recorded as failed.
        assert!(
            migration
                .failed
                .iter()
                .any(|(p, _)| p == &old.agent.join("prompts/alias.md")),
            "{:?}",
            migration.failed
        );
        let marker = read_json(&new.launcher_config.with_file_name(MARKER)).unwrap();
        assert!(marker["skipped"].to_string().contains("mine"), "{marker}");
    }

    /// The folders a linked folder copied instead fills are flushed where
    /// they end up, not under the temporary name they were filled under.
    #[cfg(unix)]
    #[test]
    fn a_linked_folder_copied_instead_is_flushed_where_it_ends_up() {
        let scratch = Scratch::new("refused-dirs");
        let (old, new) = (scratch.layout("old"), scratch.layout("new"));
        let repo = scratch.0.join("repo");
        write(&repo.join("docs/a.md"), "a");
        std::fs::create_dir_all(old.agent.join("skills")).unwrap();
        std::os::unix::fs::symlink(&repo, old.agent.join("skills/mine")).unwrap();
        let mut run = Run::new(new.launcher_config.parent().unwrap(), true);
        run.tree = AGENT_TREE;
        REFUSE_LINKS.set(true);
        run.copy_tree(&old.agent, &new.agent, &agent_skip);
        REFUSE_LINKS.set(false);
        let mine = new.agent.join("skills/mine");
        assert!(mine.join("docs/a.md").is_file());
        assert!(run.dirs.contains(&mine.join("docs")), "{:?}", run.dirs);
        assert!(run.dirs.contains(&mine), "{:?}", run.dirs);
        assert!(
            run.dirs.contains(&new.agent.join("skills")),
            "{:?}",
            run.dirs
        );
        assert!(
            run.dirs
                .iter()
                .all(|dir| !dir.to_string_lossy().contains(PARTIAL)),
            "{:?}",
            run.dirs
        );
    }

    /// A copy that went on by itself (it is no longer how the old file
    /// begins) is read once: the next resumes don't read both files again
    /// until one of them changes.
    #[cfg(unix)]
    #[test]
    fn a_diverged_copy_is_not_read_again_until_it_changes() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("diverged");
        let (source, copy) = (scratch.0.join("old.jsonl"), scratch.0.join("new.jsonl"));
        let lock = scratch.0.join(CATCH_UP_LOCK);
        write(&source, "a\nb\nc\n");
        write(&copy, "a\nx\n");
        assert!(catch_up(&lock, &source, &copy).is_ok());
        // Unreadable now: a resume that read it again would fail.
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o200)).unwrap();
        if std::fs::read(&source).is_ok() {
            eprintln!("skipped: running as root, chmod 200 is readable");
            return;
        }
        assert!(catch_up(&lock, &source, &copy).is_ok());
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "a\nx\n");
        // The old file changed: it is read again.
        let mut file = File::options().append(true).open(&source).unwrap();
        file.write_all(b"d\n").unwrap();
        drop(file);
        assert!(catch_up(&lock, &source, &copy).is_err());
    }

    /// Two resumes of one conversation (the app's and the server's) bring
    /// its copy up to date one at a time: the second finds it done and
    /// appends nothing.
    #[cfg(unix)]
    #[test]
    fn a_catch_up_waits_for_the_one_under_way() {
        let scratch = Scratch::new("catch-up-lock");
        let (source, copy) = (scratch.0.join("old.jsonl"), scratch.0.join("new.jsonl"));
        let lock = scratch.0.join(CATCH_UP_LOCK);
        write(&source, "a\nb\n");
        write(&copy, "a\n");
        let held = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .unwrap();
        held.lock().unwrap();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| catch_up(&lock, &source, &copy));
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), "a\n");
            held.unlock().unwrap();
            waiting.join().unwrap().unwrap();
        });
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "a\nb\n");
        catch_up(&lock, &source, &copy).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "a\nb\n");
    }

    /// A relative link leaving the folder copied keeps the way it went
    /// there (a link on the way is followed before a `..` after it), and
    /// one that leaves it and comes back by name is not taken for the copy.
    #[cfg(unix)]
    #[test]
    fn a_link_leaving_the_copied_folder_keeps_its_way_there() {
        let root = Path::new("/home/u/.gentle-shell/agent");
        let source = root.join("skills/mine");
        let away = PathBuf::from("../../shared/alias/../skill");
        assert_eq!(
            relinked(root, &source, away.clone()),
            root.join("skills").join(&away)
        );
        let back = PathBuf::from("../../agent/prompts");
        assert_eq!(
            relinked(root, &source, back.clone()),
            root.join("skills").join(&back)
        );
        let inside = PathBuf::from("../prompts/base.md");
        assert_eq!(relinked(root, &source, inside.clone()), inside);
    }

    /// CodeRabbit r2: with a relative home (`GENTLE_SHELL_HOME=old/agent`) a
    /// link leaving the copy names its place from the folder the process is
    /// in, never relative to the new home's folder.
    #[test]
    fn a_link_leaving_a_relative_home_names_an_absolute_place() {
        let root = Path::new("old").join("agent");
        let source = root.join("skills").join("mine");
        let away = PathBuf::from("../../../shared/alias/../skill");
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            relinked(&root, &source, away.clone()),
            cwd.join(&root).join("skills").join(&away)
        );
    }

    /// A file or link another writer (the other process, without a lock)
    /// put in place first is kept: this run's copy is dropped, nothing
    /// left under a temporary name.
    #[cfg(unix)]
    #[test]
    fn what_another_writer_published_first_is_kept() {
        let scratch = Scratch::new("no-replace");
        let (from, to) = (scratch.0.join("old"), scratch.0.join("new"));
        write(&from.join("a.json"), "old");
        std::os::unix::fs::symlink("a.json", from.join("b.json")).unwrap();
        write(&to.join("a.json"), "edited");
        write(&to.join("b.json"), "edited too");
        let mut run = Run::new(&scratch.0, false);

        run.copy_file(&from.join("a.json"), &to, &to.join("a.json"), "a.json");
        run.copy_link(
            &from,
            &from.join("b.json"),
            &to,
            &to.join("b.json"),
            "b.json",
        );

        assert_eq!(
            std::fs::read_to_string(to.join("a.json")).unwrap(),
            "edited"
        );
        assert_eq!(
            std::fs::read_to_string(to.join("b.json")).unwrap(),
            "edited too"
        );
        assert!(run.copied.is_empty(), "{:?}", run.copied);
        assert!(run.failed.is_empty(), "{:?}", run.failed);
        let mut left: Vec<_> = std::fs::read_dir(&to)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["a.json", "b.json"]);
    }

    /// A linked folder copied instead counts its folders too: one of many
    /// empty folders is left out like one of many files.
    #[cfg(unix)]
    #[test]
    fn a_linked_folder_of_too_many_folders_is_left_out() {
        let scratch = Scratch::new("refused-wide");
        let (old, new) = (scratch.layout("old"), scratch.layout("new"));
        let wide = scratch.0.join("wide");
        for i in 0..=LINK_COPY_FILES {
            std::fs::create_dir_all(wide.join(format!("d{i}"))).unwrap();
        }
        std::fs::create_dir_all(old.agent.join("skills")).unwrap();
        std::os::unix::fs::symlink(&wide, old.agent.join("skills/wide")).unwrap();

        REFUSE_LINKS.set(true);
        let migration = migrate_home(&old, &new);
        REFUSE_LINKS.set(false);
        let migration = migration.unwrap();

        assert!(new.agent.join("skills/wide").symlink_metadata().is_err());
        assert!(
            (migration.skipped.iter()).any(|(p, _)| p == &old.agent.join("skills/wide")),
            "{:?}",
            migration.skipped
        );
    }

    /// A write that can't be put in place (a folder where it goes) leaves
    /// no temporary file behind.
    #[cfg(unix)]
    #[test]
    fn a_failed_atomic_write_leaves_no_temporary_file() {
        let scratch = Scratch::new("atomic-failed");
        let path = scratch.0.join("config.json");
        write(&path.join("inside"), "x");

        assert!(write_atomically(&path, b"{}").is_err());

        let left: Vec<_> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["config.json"]);
    }

    /// A file system without locks (an NFS mount without lockd: `ENOLCK`)
    /// runs the migration without the lock, like one that says unsupported;
    /// a real error still stops it.
    #[test]
    fn missing_lock_support_is_not_an_error() {
        assert!(locks_unsupported(&io::Error::from(
            io::ErrorKind::Unsupported
        )));
        #[cfg(target_os = "linux")]
        {
            assert!(locks_unsupported(&io::Error::from_raw_os_error(37)));
            assert!(locks_unsupported(&io::Error::from_raw_os_error(95)));
            assert!(!locks_unsupported(&io::Error::from_raw_os_error(13)));
        }
        assert!(!locks_unsupported(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }
}
