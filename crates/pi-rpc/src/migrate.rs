//! The embedded Gentle Shell keeps a home of its own (`<app data dir>/shell`,
//! [`crate::embedded`]), so the first time it is used it starts empty while
//! the user's sign-ins, conversations and settings sit in the home the app
//! used before (gentle-ai's managed install, `~/.gentle-shell`, or whatever
//! `config.json` / `GENTLE_SHELL_ARGS` chose: [`crate::home`]). This copies
//! what the new home lacks from that one, once, before the first Gentle
//! Shell starts in it (the app at startup, through
//! [`crate::adopt_standalone_config`], and `gentle-shell-server` before it
//! restores its sessions):
//!
//! - the Pi agent dir (`auth.json`, `models.json`, `settings.json`,
//!   `sessions/`, `mcp.json`, extensions, skills, prompts, themes,
//!   `AGENTS.md`, …), except what Pi re-creates in the new home itself:
//!   installed packages (`npm/`, `git/`: `settings.json` still lists them and
//!   Pi installs missing ones at startup, with the shipped Node and into the
//!   new home), downloaded tools (`bin/`), caches (`tmp/`, `pi-pretty/`) and
//!   logs;
//! - the Gentle AI config folder (profiles, permission mode, the Claude
//!   bridge, …), and an older `<home>/gentle-ai` that
//!   [`crate::adopt_standalone_config`] has not adopted yet;
//! - the launcher config's `provisioned` record for that agent dir, under
//!   the new agent dir's key, so Setup (and the launcher) see it set up. Not
//!   its `home` mode, which would send the embedded Shell elsewhere.
//!
//! Nothing that exists in the new home is overwritten (the launcher config
//! only gains the missing key) and the old home is only read. Copying, not
//! moving: the user's own `gentle-shell` keeps using it.
//!
//! Crash-safe and once: each file is written under a temporary name and
//! renamed into place, so a file cut off never counts as copied; a run that
//! stops half way is resumed by the next one (only what is still missing is
//! copied); a marker, written last, ends it for good, so what the user
//! deletes afterwards stays deleted. App and server may run it at the same
//! time: an exclusive lock on a file in the new home (released by the system
//! if a process dies) makes the second wait and then find the marker.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// A Gentle Shell home: its Pi agent dir, its Gentle AI config folder and
/// its launcher config (`config.json`), where `provisioned` lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeLayout {
    pub agent: PathBuf,
    pub config: PathBuf,
    pub launcher_config: PathBuf,
}

/// What a migration did: the files it wrote in the new home, or that an
/// earlier one had already finished.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Migration {
    pub copied: Vec<PathBuf>,
    pub already_done: bool,
}

/// Written last, beside the new launcher config: the home it came from.
const MARKER: &str = "migrated-from.json";

/// Held while a migration runs.
const LOCK: &str = ".migration.lock";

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

/// Deep enough for any session tree; stops a link that loops.
const MAX_DEPTH: usize = 32;

/// Fill the embedded Gentle Shell's home from the previous one, when the
/// embedded Shell is the one chosen (else nothing). See the module docs.
pub fn migrate_embedded_home() -> io::Result<Migration> {
    let Some(install) = crate::launch::chosen_embedded_install() else {
        return Ok(Migration::default());
    };
    let homes = install.homes();
    let to = HomeLayout {
        agent: homes.agent,
        config: homes.config,
        launcher_config: install.config_file(),
    };
    migrate_home(&crate::home::previous_layout(), &to)
}

/// Copy into `to` what it lacks from `from`, once (see the module docs).
pub fn migrate_home(from: &HomeLayout, to: &HomeLayout) -> io::Result<Migration> {
    let home = to
        .launcher_config
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&home)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(LOCK))?;
    lock.lock()?;
    if home.join(MARKER).exists() {
        return Ok(Migration {
            copied: Vec::new(),
            already_done: true,
        });
    }
    let mut copied = Vec::new();
    if same_dir(&from.agent, &to.agent) {
        return finish(&home, from, copied);
    }
    if from.agent.is_dir() {
        copy_missing(&from.agent, &to.agent, 0, &mut copied, &|depth, name| {
            depth == 0 && AGENT_SKIP.contains(&name)
        })?;
    }
    let launcher_config = from.launcher_config.clone();
    let skip_config = |depth: usize, name: &str| {
        name == ADOPTED_MARKER
            || (depth == 0
                && launcher_config.file_name().is_some_and(|n| n == name)
                && launcher_config.parent() == Some(from.config.as_path()))
    };
    if from.config.is_dir() && !same_dir(&from.config, &to.config) {
        copy_missing(&from.config, &to.config, 0, &mut copied, &skip_config)?;
    }
    // The folder an older launcher kept beside the agent dir, unless the
    // current one already adopted it (then it is history).
    if let Some(legacy) = from.agent.parent().map(|parent| parent.join("gentle-ai"))
        && legacy != from.config
        && legacy.is_dir()
        && !from.config.join(ADOPTED_MARKER).exists()
        && !same_dir(&legacy, &to.config)
    {
        copy_missing(&legacy, &to.config, 0, &mut copied, &skip_config)?;
    }
    if copy_provisioned(from, to)? {
        copied.push(to.launcher_config.clone());
    }
    finish(&home, from, copied)
}

/// Write the marker (last) and report.
fn finish(home: &Path, from: &HomeLayout, copied: Vec<PathBuf>) -> io::Result<Migration> {
    let marker = serde_json::json!({
        "agent": from.agent,
        "config": from.config,
        "launcherConfig": from.launcher_config,
    });
    write_atomically(&home.join(MARKER), marker.to_string().as_bytes())?;
    Ok(Migration {
        copied,
        already_done: false,
    })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((dunce::canonicalize(a), dunce::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Copy every file of `from` that `to` doesn't have, recursively, each under
/// a temporary name renamed into place. Links are followed (their content is
/// copied); lock and temporary files and what `skip(depth, name)` names are
/// left out.
fn copy_missing(
    from: &Path,
    to: &Path,
    depth: usize,
    copied: &mut Vec<PathBuf>,
    skip: &dyn Fn(usize, &str) -> bool,
) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text.ends_with(".lock")
            || text.ends_with(".tmp")
            || text.ends_with(PARTIAL)
            || skip(depth, &text)
        {
            continue;
        }
        let (source, dest) = (entry.path(), to.join(&name));
        // A dangling link or a file that went away meanwhile: nothing to copy.
        let Ok(meta) = std::fs::metadata(&source) else {
            continue;
        };
        if meta.is_dir() {
            copy_missing(&source, &dest, depth + 1, copied, skip)?;
        } else if meta.is_file() && dest.symlink_metadata().is_err() {
            std::fs::create_dir_all(to)?;
            let partial = to.join(format!("{text}{PARTIAL}"));
            // `fs::copy` keeps the permission bits (0600 sign-ins stay private).
            std::fs::copy(&source, &partial)?;
            std::fs::rename(&partial, &dest)?;
            copied.push(dest);
        }
    }
    Ok(())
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
/// that isn't a JSON object is left alone.
fn copy_provisioned(from: &HomeLayout, to: &HomeLayout) -> io::Result<bool> {
    let Some(source) = read_json(&from.launcher_config) else {
        return Ok(false);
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

/// Write `path` through a temporary file renamed over it.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let partial = path.with_file_name(format!("{name}{PARTIAL}"));
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)
}

/// The conversation a restored tab resumes (`--session <path>`): its copy in
/// the embedded Shell's home when `path` is in the sessions folder of the
/// home it was migrated from and the copy exists; else `path`.
pub fn migrated_session(path: &Path) -> PathBuf {
    match crate::launch::chosen_embedded_install() {
        Some(install) => {
            let homes = install.homes();
            migrated_session_in(
                &HomeLayout {
                    agent: homes.agent,
                    config: homes.config,
                    launcher_config: install.config_file(),
                },
                path,
            )
        }
        None => path.to_path_buf(),
    }
}

/// [`migrated_session`] for the home `to`.
pub fn migrated_session_in(to: &HomeLayout, path: &Path) -> PathBuf {
    let Some(marker) = to
        .launcher_config
        .parent()
        .and_then(|home| read_json(&home.join(MARKER)))
    else {
        return path.to_path_buf();
    };
    let Some(agent) = marker.get("agent").and_then(Value::as_str) else {
        return path.to_path_buf();
    };
    let old = Path::new(agent).join("sessions");
    let new = to.agent.join("sessions");
    let olds = [Some(old.clone()), dunce::canonicalize(&old).ok()];
    let paths = [Some(path.to_path_buf()), dunce::canonicalize(path).ok()];
    for base in olds.iter().flatten() {
        for candidate in paths.iter().flatten() {
            if let Ok(rest) = candidate.strip_prefix(base) {
                let copy = new.join(rest);
                if copy.is_file() {
                    return copy;
                }
            }
        }
    }
    path.to_path_buf()
}
