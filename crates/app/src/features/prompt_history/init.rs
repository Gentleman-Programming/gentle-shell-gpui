//! What runs once before a folder's first capture of a launch, as the
//! extension's writer does (`store.ts`): the legacy stores move into the
//! global seed once, and a folder with few prompts is seeded once from its
//! session transcripts. Each step fails on its own; nothing of it stops a
//! capture, and a seed is never regenerated, so a deleted prompt cannot
//! come back from a transcript.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use gentle_core::prompt_history::{identity, record, scan};
use gentle_core::sessions::session_dir_name;
use serde_json::Value;

use super::{
    replace_private,
    store::{self, Hidden},
};

/// How many prompts a folder is seeded with, at most.
const SEED_TARGET: usize = 500;
pub(super) const GLOBAL_SEED: &str = "history-global.jsonl";
pub(super) const SEED: &str = "seed.jsonl";
const LEGACY_ARRAY: &str = "editor-history.json";
const LEGACY_LINES: &str = "editor-history.jsonl";

/// The store roots whose legacy stores moved this launch; one a failed
/// or locked migration is left out of, to be tried again.
static MIGRATED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
/// The folders seeded this launch.
static SEEDED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Run before a folder's first capture of a launch.
pub(super) fn before_capture(root: &Path, cwd: &Path, agent: &Path) {
    let key = root.to_string_lossy().to_string();
    let migrated = || {
        MIGRATED
            .lock()
            .is_ok_and(|migrated| migrated.contains(&key))
    };
    if !migrated() && migrate(root, agent).is_ok() {
        let _ = MIGRATED
            .lock()
            .is_ok_and(|mut migrated| migrated.insert(key));
    }
    let first = SEEDED.lock().is_ok_and(|mut seeded| {
        seeded.insert(store::project_dir(root, cwd).to_string_lossy().to_string())
    });
    if first {
        let _ = seed(root, cwd, &agent.join("sessions"));
    }
}

/// `path` with `suffix` appended to its name.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut sibling = path.as_os_str().to_owned();
    sibling.push(suffix);
    PathBuf::from(sibling)
}

/// The legacy stores into the global seed, under a lock folder: whoever
/// creates it migrates, and one already there means another process is at
/// it, which is an error so that it is tried again. Returns how many
/// prompts moved.
fn migrate(root: &Path, agent: &Path) -> io::Result<usize> {
    store::create_private_dir(root)?;
    let seed = root.join(GLOBAL_SEED);
    let lock = sibling(&seed, ".migration-lock");
    take_migration_lock(&lock)?;
    // The seed is read and rewritten under the writer's lock, so a delete
    // never interleaves with it and restores a removed line.
    let result = store::with_writes(|| migrate_locked(root, agent));
    let _ = fs::remove_file(owner_file(&lock));
    let _ = fs::remove_dir(&lock);
    result
}

/// The file beside the lock folder that names the process holding it.
fn owner_file(lock: &Path) -> PathBuf {
    sibling(lock, ".pid")
}

/// Create the lock folder and own it. One already there belongs to another
/// process while that one runs, and is taken over once it is gone: a
/// process that dies mid-migration never releases it. A folder without a
/// pid is the extension's, which writes none, so it stays busy as before.
fn take_migration_lock(lock: &Path) -> io::Result<()> {
    let busy = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "another process is migrating the legacy history",
        )
    };
    for _ in 0..2 {
        match fs::create_dir(lock) {
            Ok(()) => {
                // A folder left without its pid would stay busy for good.
                if let Err(err) = fs::write(owner_file(lock), std::process::id().to_string()) {
                    let _ = fs::remove_dir(lock);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let owner = fs::read_to_string(owner_file(lock))
                    .ok()
                    .and_then(|pid| pid.trim().parse::<u32>().ok());
                match owner {
                    Some(pid) if !crate::features::sessions::manage::process_exists(pid) => {
                        let _ = fs::remove_file(owner_file(lock));
                        let _ = fs::remove_dir(lock);
                    }
                    _ => return Err(busy()),
                }
            }
            Err(_) => return Err(busy()),
        }
    }
    Err(busy())
}

fn migrate_locked(root: &Path, agent: &Path) -> io::Result<usize> {
    let seed = root.join(GLOBAL_SEED);
    // A seed that cannot be read stops the migration here: rewriting it
    // without the prompts it holds would lose them for good.
    let existing: Vec<record::Record> = if seed.exists() {
        store::records_of(&String::from_utf8_lossy(&fs::read(&seed)?))
    } else {
        Vec::new()
    };
    let mut known: HashSet<String> = existing
        .iter()
        .map(|entry| identity::identity(&entry.text))
        .collect();
    let mut collected: Vec<record::Record> = Vec::new();

    // The pre-v1 array, newest first, read exactly once: one that cannot be
    // parsed is left alone rather than archived half-read.
    let array = agent.join(LEGACY_ARRAY);
    if array.exists() {
        let raw = fs::read_to_string(&array)?;
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the legacy history is not an array",
            )
        };
        let Value::Array(values) = serde_json::from_str(&raw).map_err(|_| invalid())? else {
            return Err(invalid());
        };
        for item in values.into_iter().rev() {
            let text = match item {
                Value::String(text) => Some(text),
                Value::Object(fields) => fields
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                _ => None,
            };
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                collect(
                    &mut known,
                    &mut collected,
                    record::Record {
                        v: 1.0,
                        text,
                        ts: None,
                    },
                );
            }
        }
    }

    // The v1 single-file store, chronological; its `.imported` twin first.
    let lines = agent.join(LEGACY_LINES);
    for source in [sibling(&lines, ".imported"), lines.clone()] {
        if source.exists() {
            for entry in store::read_records(&source) {
                collect(&mut known, &mut collected, entry);
            }
        }
    }

    if collected.is_empty() {
        return Ok(0);
    }
    // A prompt deleted before is not brought back by its legacy copy, and
    // a list nobody can trust stops the migration here: writing the seed
    // and archiving the array now would bring deleted prompts back for
    // good. The files stay for a launch that can read the list.
    let hidden = match store::read_hidden(root) {
        Hidden::Trusted(hidden) => hidden,
        Hidden::Untrusted => {
            return Err(io::Error::other(
                "the hide list cannot be read, so nothing moves",
            ));
        }
    };
    collected.retain(|entry| !store::is_hidden(&hidden, &entry.text));
    if collected.is_empty() {
        return Ok(0);
    }
    let moved = collected.len();
    let mut all = existing;
    all.extend(collected);
    replace_private(&seed, &entry_lines(&all))?;
    // The array is immutable once read; the v1 lines stay live for older writers.
    if array.exists() {
        let _ = fs::rename(&array, sibling(&array, ".imported"));
    }
    Ok(moved)
}

/// Take a prompt the seed does not hold yet.
fn collect(known: &mut HashSet<String>, into: &mut Vec<record::Record>, entry: record::Record) {
    let key = identity::identity(&entry.text);
    if known.insert(key) {
        into.push(entry);
    }
}

/// Store lines, one per entry, each ended by a newline.
fn entry_lines(entries: &[record::Record]) -> String {
    let mut out = String::new();
    for entry in entries {
        out.push_str(&store::entry_line(entry.v, &entry.text, entry.ts));
    }
    out
}

/// How many prompts a folder's files hold, and which ones.
fn existing_prompts(dir: &Path) -> (usize, HashSet<String>) {
    let mut known = HashSet::new();
    let mut count = 0;
    for file in store::list_files(dir) {
        for entry in &file.entries {
            count += 1;
            known.insert(identity::identity(&entry.text));
        }
    }
    (count, known)
}

/// Seed a folder with few prompts from its session transcripts, the newest
/// file first and each prompt once, until it has [`SEED_TARGET`]: never a
/// command or a hidden one. Written once; an existing seed stays as it is.
fn seed(root: &Path, cwd: &Path, sessions: &Path) -> io::Result<usize> {
    let dir = store::project_dir(root, cwd);
    let (existing, mut known) = existing_prompts(&dir);
    if existing >= SEED_TARGET {
        return Ok(0);
    }
    let seed = dir.join(SEED);
    if seed.exists() {
        return Ok(0);
    }
    // A wrongly seeded prompt would be permanent, so an untrusted tombstone
    // file waits for another launch.
    let hidden = match store::read_hidden(root) {
        Hidden::Trusted(keys) => keys,
        Hidden::Untrusted => return Ok(0),
    };
    let mut files = transcripts_for(sessions, cwd);
    files.sort_by(|a, b| {
        store::mtime_ms(b)
            .partial_cmp(&store::mtime_ms(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut collected: Vec<record::Record> = Vec::new();
    'file: for file in &files {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        if !names_project(&text, cwd) {
            continue;
        }
        let prompts = scan::extract_prompts(&text, Some(store::mtime_ms(file))).prompts;
        for prompt in prompts.iter().rev() {
            if record::is_likely_command(&prompt.text) || store::is_hidden(&hidden, &prompt.text) {
                continue;
            }
            let key = identity::identity(&prompt.text);
            if !known.insert(key) {
                continue;
            }
            collected.push(record::Record {
                v: 1.0,
                text: prompt.text.clone(),
                ts: prompt.ts,
            });
            if collected.len() >= SEED_TARGET - existing {
                break 'file;
            }
        }
    }
    if collected.is_empty() {
        return Ok(0);
    }
    let seeded = collected.len();
    collected.reverse();
    store::create_private_dir(&dir)?;
    replace_private(&seed, &entry_lines(&collected))?;
    Ok(seeded)
}

/// Whether a transcript is of `cwd`: its header names it, or carries no
/// folder at all.
fn names_project(transcript: &str, cwd: &Path) -> bool {
    transcript
        .lines()
        .next()
        .and_then(scan::header_cwd)
        .is_some_and(|header| match header {
            Some(project) => Path::new(&project) == cwd,
            None => true,
        })
}

/// The session files that name this folder: one level under the sessions
/// root, each directory's `*.jsonl`.
fn transcripts_for(sessions: &Path, cwd: &Path) -> Vec<PathBuf> {
    let marker = format!("{MAIN_SEPARATOR}{}{MAIN_SEPARATOR}", session_dir_name(cwd));
    let Ok(dirs) = fs::read_dir(sessions) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for dir in dirs.flatten() {
        if !dir.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(children) = fs::read_dir(dir.path()) else {
            continue;
        };
        for child in children.flatten() {
            let path = child.path();
            let a_transcript = child.file_type().is_ok_and(|kind| kind.is_file())
                && path.extension().is_some_and(|ext| ext == "jsonl");
            if a_transcript {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .into_iter()
        .filter(|file| file.to_string_lossy().contains(&marker))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gs-history-init-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// A session directory named as the sessions root names `cwd`'s.
    fn session_dir(sessions: &Path, cwd: &Path) -> PathBuf {
        sessions.join(gentle_core::sessions::session_dir_name(cwd))
    }

    fn transcript(prompts: &[(String, u64)]) -> String {
        transcript_in(None, prompts)
    }

    /// A transcript whose header names `cwd`, when given.
    fn transcript_in(cwd: Option<&Path>, prompts: &[(String, u64)]) -> String {
        let header = match cwd {
            Some(cwd) => {
                serde_json::json!({ "type": "session", "version": 3, "cwd": cwd }).to_string()
            }
            None => String::from(r#"{"type":"session","version":3}"#),
        };
        let mut text = header;
        for (content, timestamp) in prompts {
            text.push_str(&format!(
                "\n{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":{},\"timestamp\":{timestamp}}}}}",
                serde_json::to_string(content).unwrap()
            ));
        }
        text.push('\n');
        text
    }

    #[test]
    fn the_legacy_stores_move_into_the_global_seed_once() {
        let root = temp("migrate-root");
        let agent = temp("migrate-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(
            agent.join(LEGACY_ARRAY),
            r#"["newest", {"text": "older"}, 5]"#,
        )
        .unwrap();
        fs::write(
            agent.join(LEGACY_LINES),
            concat!(
                "{\"v\":1,\"text\":\"from v1\",\"ts\":7}\n",
                "{not a line\n",
                "{\"v\":1,\"text\":\"newest\"}\n",
            ),
        )
        .unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(GLOBAL_SEED),
            "{\"v\":1,\"text\":\"older\",\"ts\":3}\n",
        )
        .unwrap();

        assert_eq!(
            migrate(&root, &agent).unwrap(),
            2,
            "the seed held one of the three already"
        );
        assert_eq!(
            fs::read_to_string(root.join(GLOBAL_SEED)).unwrap(),
            concat!(
                "{\"v\":1,\"text\":\"older\",\"ts\":3}\n",
                "{\"v\":1,\"text\":\"newest\"}\n",
                "{\"v\":1,\"text\":\"from v1\",\"ts\":7}\n",
            ),
            "the existing seed, then the array oldest first, then the v1 lines"
        );
        assert!(
            agent.join(format!("{LEGACY_ARRAY}.imported")).exists(),
            "the array is archived"
        );
        assert!(agent.join(LEGACY_LINES).exists(), "the v1 lines stay live");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "the lock is gone");
        assert_eq!(
            migrate(&root, &agent).unwrap(),
            0,
            "nothing is left to move"
        );
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&agent).unwrap();
    }

    #[test]
    fn a_lock_that_exists_means_another_process_is_at_it() {
        let root = temp("lock-root");
        let agent = temp("lock-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(agent.join(LEGACY_LINES), "{\"v\":1,\"text\":\"waiting\"}\n").unwrap();
        fs::create_dir_all(sibling(&root.join(GLOBAL_SEED), ".migration-lock")).unwrap();
        assert_eq!(
            migrate(&root, &agent).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "and not taken as done"
        );
        assert!(!root.join(GLOBAL_SEED).exists());
        assert!(
            root.join("history-global.jsonl.migration-lock").exists(),
            "the other process's lock stays"
        );
        for dir in [root, agent] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The pid of a process that has exited: this test binary's, run to
    /// list its tests and waited for.
    fn an_exited_pid() -> u32 {
        let mut list = std::process::Command::new(std::env::current_exe().unwrap());
        list.arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = list.spawn().unwrap();
        let pid = child.id();
        assert!(child.wait_with_output().unwrap().status.success());
        pid
    }

    fn abandoned_lock(root: &Path, pid: u32) -> PathBuf {
        let lock = sibling(&root.join(GLOBAL_SEED), ".migration-lock");
        fs::create_dir_all(&lock).unwrap();
        fs::write(owner_file(&lock), pid.to_string()).unwrap();
        lock
    }

    #[test]
    fn a_lock_of_a_process_that_is_gone_is_taken_over() {
        let root = temp("gone-root");
        let agent = temp("gone-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(agent.join(LEGACY_LINES), "{\"v\":1,\"text\":\"waiting\"}\n").unwrap();
        let lock = abandoned_lock(&root, an_exited_pid());

        assert_eq!(migrate(&root, &agent).unwrap(), 1, "the migration runs");

        assert!(!lock.exists(), "the stale lock goes");
        assert!(!owner_file(&lock).exists(), "and so does its pid");
        assert_eq!(
            fs::read_to_string(root.join(GLOBAL_SEED)).unwrap(),
            "{\"v\":1,\"text\":\"waiting\"}\n"
        );
        for dir in [root, agent] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_lock_of_a_running_process_stays_busy() {
        let root = temp("busy-root");
        let agent = temp("busy-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(agent.join(LEGACY_LINES), "{\"v\":1,\"text\":\"waiting\"}\n").unwrap();
        let lock = abandoned_lock(&root, std::process::id());

        assert_eq!(
            migrate(&root, &agent).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        assert!(lock.exists(), "the other process's lock stays");
        assert!(!root.join(GLOBAL_SEED).exists());
        for dir in [root, agent] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_lock_whose_owner_cannot_be_written_is_not_left_behind() {
        let root = temp("unowned-root");
        let agent = temp("unowned-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&root).unwrap();
        let line = store::entry_line(1.0, "waiting", None);
        fs::write(agent.join(LEGACY_LINES), &line).unwrap();
        let lock = sibling(&root.join(GLOBAL_SEED), ".migration-lock");
        // The owner file cannot be written: a folder stands where it goes.
        fs::create_dir_all(owner_file(&lock)).unwrap();

        assert!(migrate(&root, &agent).is_err(), "the take fails");

        assert!(
            !lock.exists(),
            "a take that failed owns nothing and leaves no lock folder behind"
        );
        fs::remove_dir_all(owner_file(&lock)).unwrap();
        assert_eq!(
            migrate(&root, &agent).unwrap(),
            1,
            "the next launch migrates"
        );
        assert_eq!(fs::read_to_string(root.join(GLOBAL_SEED)).unwrap(), line);
        for dir in [root, agent] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn an_array_that_cannot_be_read_is_left_alone() {
        let root = temp("bad-root");
        let agent = temp("bad-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(agent.join(LEGACY_ARRAY), "{not an array").unwrap();
        assert!(migrate(&root, &agent).is_err());
        assert!(
            agent.join(LEGACY_ARRAY).exists(),
            "nothing half-read is archived"
        );
        assert!(!root.join(GLOBAL_SEED).exists());
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            0,
            "the lock is gone all the same"
        );
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&agent).unwrap();
    }

    #[test]
    fn a_hide_list_nobody_can_trust_stops_the_migration_before_anything_moves() {
        let root = temp("distrust-root");
        let agent = temp("distrust-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&root).unwrap();
        let legacy = r#"["deleted before", "kept"]"#;
        fs::write(agent.join(LEGACY_ARRAY), legacy).unwrap();
        fs::write(root.join("hidden.json"), "{}").unwrap();

        assert!(migrate(&root, &agent).is_err(), "not trusted, not migrated");
        assert!(
            !root.join(GLOBAL_SEED).exists(),
            "no seed: a deleted prompt would be in it"
        );
        assert_eq!(
            fs::read_to_string(agent.join(LEGACY_ARRAY)).unwrap(),
            legacy,
            "the legacy array is left for a trusted list"
        );
        assert!(!agent.join("editor-history.json.imported").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "the lock is gone");

        // Once the list can be trusted again, the migration runs and the
        // prompt deleted before stays out.
        fs::write(
            root.join("hidden.json"),
            serde_json::to_string(&["deleted before"]).unwrap(),
        )
        .unwrap();
        assert_eq!(migrate(&root, &agent).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(root.join(GLOBAL_SEED)).unwrap(),
            store::entry_line(1.0, "kept", None),
            "only the prompt that was not deleted"
        );
        assert!(
            !agent.join(LEGACY_ARRAY).exists()
                && agent.join("editor-history.json.imported").exists(),
            "archived only now"
        );
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&agent).unwrap();
    }

    #[test]
    fn a_folder_with_few_prompts_is_seeded_from_its_newest_transcripts_first() {
        let root = temp("seed-root");
        let project = temp("seed-project");
        let sessions = temp("seed-sessions");
        fs::create_dir_all(&project).unwrap();
        let mine = session_dir(&sessions, &project);
        fs::create_dir_all(&mine).unwrap();
        fs::write(
            mine.join("older.jsonl"),
            transcript(&[
                ("first".to_string(), 10),
                ("/cmd".to_string(), 11),
                ("second".to_string(), 12),
            ]),
        )
        .unwrap();
        fs::write(
            mine.join("newer.jsonl"),
            transcript(&[("third".to_string(), 20)]),
        )
        .unwrap();
        let other = sessions.join("--elsewhere--");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("x.jsonl"),
            transcript(&[("elsewhere".to_string(), 30)]),
        )
        .unwrap();
        // The folder already holds one prompt.
        let capture = store::project_dir(&root, &project).join("capture.jsonl");
        fs::create_dir_all(capture.parent().unwrap()).unwrap();
        fs::write(&capture, "{\"v\":1,\"text\":\"second\",\"ts\":9}\n").unwrap();

        assert_eq!(seed(&root, &project, &sessions).unwrap(), 2);
        let seed_file = store::project_dir(&root, &project).join(SEED);
        assert_eq!(
            fs::read_to_string(&seed_file).unwrap(),
            concat!(
                "{\"v\":1,\"text\":\"first\",\"ts\":10}\n",
                "{\"v\":1,\"text\":\"third\",\"ts\":20}\n",
            ),
            "the newest file first, the known and the command skipped, written oldest first"
        );
        let before = fs::read_to_string(&seed_file).unwrap();
        assert_eq!(
            seed(&root, &project, &sessions).unwrap(),
            0,
            "a seed is never regenerated"
        );
        assert_eq!(fs::read_to_string(&seed_file).unwrap(), before);
        for dir in [root, project, sessions] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_hidden_prompt_is_not_seeded_and_an_untrusted_tombstone_file_waits() {
        let root = temp("hidden-root");
        let project = temp("hidden-project");
        let sessions = temp("hidden-sessions");
        fs::create_dir_all(&project).unwrap();
        let mine = session_dir(&sessions, &project);
        fs::create_dir_all(&mine).unwrap();
        fs::write(
            mine.join("one.jsonl"),
            transcript(&[("keep".to_string(), 10), ("drop".to_string(), 20)]),
        )
        .unwrap();

        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("hidden.json"), "not json").unwrap();
        assert_eq!(seed(&root, &project, &sessions).unwrap(), 0);
        assert!(!store::project_dir(&root, &project).join(SEED).exists());

        fs::write(
            root.join("hidden.json"),
            format!(
                "[{}]",
                serde_json::to_string(&identity::tombstone_key(&super::super::store::sha256_hex(
                    identity::identity("drop").as_bytes()
                )))
                .unwrap()
            ),
        )
        .unwrap();
        assert_eq!(seed(&root, &project, &sessions).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(store::project_dir(&root, &project).join(SEED)).unwrap(),
            "{\"v\":1,\"text\":\"keep\",\"ts\":10}\n"
        );
        for dir in [root, project, sessions] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_seed_that_cannot_be_read_stops_the_migration_before_anything_moves() {
        let root = temp("stop-root");
        let agent = temp("stop-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            agent.join(LEGACY_LINES),
            [
                serde_json::json!({ "v": 1, "text": "waiting" }).to_string(),
                String::from("\n"),
            ]
            .concat(),
        )
        .unwrap();
        // A seed that is not a file cannot be read as one.
        fs::create_dir_all(root.join(GLOBAL_SEED)).unwrap();

        assert!(migrate(&root, &agent).is_err());

        assert!(root.join(GLOBAL_SEED).is_dir(), "the seed is left as it is");
        assert!(!root.join("history-global.jsonl.migration-lock").exists());
        for dir in [root, agent] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn each_store_migrates_its_own_legacy_history_once_a_drain() {
        let first = temp("drain-first-root");
        let second = temp("drain-second-root");
        let busy = temp("drain-busy-root");
        let agent = temp("drain-agent");
        let project = temp("drain-project");
        fs::create_dir_all(agent.join("sessions")).unwrap();
        fs::create_dir_all(&project).unwrap();
        let line = "{\"v\":1,\"text\":\"from this store\"}\n";

        before_capture(&first, &project, &agent);
        assert!(
            !first.join(GLOBAL_SEED).exists(),
            "the first store holds nothing to move"
        );

        fs::write(agent.join(LEGACY_LINES), line).unwrap();
        let lock = sibling(&busy.join(GLOBAL_SEED), ".migration-lock");
        fs::create_dir_all(&lock).unwrap();
        before_capture(&busy, &project, &agent);
        assert!(
            !busy.join(GLOBAL_SEED).exists(),
            "a busy lock migrates nothing"
        );
        assert!(lock.exists(), "the other process's lock stays");

        before_capture(&second, &project, &agent);
        assert_eq!(
            fs::read_to_string(second.join(GLOBAL_SEED)).unwrap(),
            line,
            "the second store imports in the same launch"
        );
        assert!(!first.join(GLOBAL_SEED).exists(), "and only its own store");

        fs::remove_dir(&lock).unwrap();
        before_capture(&busy, &project, &agent);
        assert_eq!(
            fs::read_to_string(busy.join(GLOBAL_SEED)).unwrap(),
            line,
            "a busy lock is retried"
        );
        for dir in [first, second, busy, agent, project] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_transcript_of_another_project_sharing_the_marker_is_not_seeded() {
        let root = temp("cwd-root");
        let base = temp("cwd-base");
        let sessions = temp("cwd-sessions");
        let project = base.join("a-b");
        let other = base.join("a").join("b");
        for dir in [&project, &other] {
            fs::create_dir_all(dir).unwrap();
        }
        assert_eq!(
            gentle_core::sessions::session_dir_name(&project),
            gentle_core::sessions::session_dir_name(&other),
            "the two folders share a marker"
        );
        let mine = session_dir(&sessions, &project);
        fs::create_dir_all(&mine).unwrap();
        fs::write(
            mine.join("1.jsonl"),
            transcript_in(Some(&other), &[("other".to_string(), 10)]),
        )
        .unwrap();
        fs::write(
            mine.join("2.jsonl"),
            transcript_in(Some(&project), &[("mine".to_string(), 20)]),
        )
        .unwrap();
        fs::write(
            mine.join("3.jsonl"),
            transcript_in(None, &[("no cwd".to_string(), 30)]),
        )
        .unwrap();

        assert_eq!(seed(&root, &project, &sessions).unwrap(), 2);
        let seeded = fs::read_to_string(store::project_dir(&root, &project).join(SEED)).unwrap();
        let mut seeded: Vec<&str> = seeded.lines().collect();
        let mut expected = [
            "{\"v\":1,\"text\":\"mine\",\"ts\":20}",
            "{\"v\":1,\"text\":\"no cwd\",\"ts\":30}",
        ];
        seeded.sort_unstable();
        expected.sort_unstable();
        assert_eq!(
            seeded, expected,
            "only this project's, and a header without a cwd, whatever the file order"
        );
        for dir in [root, base, sessions] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_store_that_migrated_once_is_not_migrated_again_this_launch() {
        let root = temp("once-root");
        let agent = temp("once-agent");
        let project = temp("once-project");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&project).unwrap();

        before_capture(&root, &project, &agent);
        fs::write(
            agent.join(LEGACY_LINES),
            "{\"v\":1,\"text\":\"late legacy\"}\n",
        )
        .unwrap();
        before_capture(&root, &project, &agent);

        assert!(
            !root.join(GLOBAL_SEED).exists(),
            "a store that migrated is left alone for the rest of the launch"
        );
        for dir in [root, agent, project] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_deleted_legacy_prompt_is_not_imported_again() {
        use gentle_core::prompt_history::selector::Scope;
        let root = temp("tombstone-root");
        let agent = temp("tombstone-agent");
        let project = temp("tombstone-project");
        let line = "{\"v\":1,\"text\":\"from v1\"}\n";
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&project).unwrap();
        fs::write(agent.join(LEGACY_LINES), line).unwrap();
        before_capture(&root, &project, &agent);
        let seed = root.join(GLOBAL_SEED);
        assert_eq!(fs::read_to_string(&seed).unwrap(), line);

        assert_eq!(
            super::super::load::delete_from(&root, Scope::Global, &project, "from v1"),
            super::super::load::Deleted::Removed {
                failed: 0,
                hidden: true
            }
        );
        assert_eq!(
            migrate(&root, &agent).unwrap(),
            0,
            "a hidden prompt is not collected"
        );
        assert!(
            !fs::read_to_string(&seed).unwrap().contains("from v1"),
            "the seed lacks the deleted prompt"
        );
        assert!(agent.join(LEGACY_LINES).exists(), "the v1 lines stay live");
        for dir in [root, agent, project] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_folder_with_a_non_ascii_name_is_seeded() {
        let root = temp("café-root");
        let base = temp("café-base");
        let sessions = temp("café-sessions");
        let project = base.join("café");
        fs::create_dir_all(&project).unwrap();
        let mine = session_dir(&sessions, &project);
        fs::create_dir_all(&mine).unwrap();
        fs::write(
            mine.join("one.jsonl"),
            transcript_in(Some(&project), &[("un café".to_string(), 10)]),
        )
        .unwrap();

        assert_eq!(seed(&root, &project, &sessions).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(store::project_dir(&root, &project).join(SEED)).unwrap(),
            "{\"v\":1,\"text\":\"un café\",\"ts\":10}\n"
        );
        for dir in [root, base, sessions] {
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
