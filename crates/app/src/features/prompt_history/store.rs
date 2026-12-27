//! The store's files, laid out as the extension lays them out
//! (`store.ts`): `<agent>/history/projects/<hash>/*.jsonl`, one JSON line
//! per prompt, and `registry.json`, naming each hash's folder. Prompts can
//! carry anything pasted into the composer, so the files are for this user
//! alone; and nothing here fails a caller: a capture that cannot be written
//! is dropped, as the extension drops it.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use gentle_core::prompt_history::{
    drain::{self, Entry},
    gc, identity, record,
    roots::Stores,
    selector::Scope,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::{init, policy, replace_private};
use gentle_core::prompt_history::policy as core_policy;

const PROJECTS: &str = "projects";
const REGISTRY: &str = "registry.json";
const HIDDEN: &str = "hidden.json";
const LOCK: &str = "store.lock";

/// One lock for this process's writes to the stores, held by the app's
/// append and by its rewrites (a sweep, a compaction): what the app
/// appends while a file is rewritten is carried, never lost. Taken after
/// [`lock_store`], never before, so two writers of one store agree on
/// the order. The TUI's extension takes neither; what it appends past a
/// carry's read depends on its own timing, as before.
static WRITES: Mutex<()> = Mutex::new(());

/// Run `f` under [`WRITES`]: a caller that already holds it must not call
/// in, and `init::before_capture` runs before [`append_capture`] takes it.
pub(super) fn with_writes<T>(f: impl FnOnce() -> T) -> T {
    let _guard = lock_writes();
    f()
}

/// Hold [`WRITES`], a poisoned lock included.
fn lock_writes() -> std::sync::MutexGuard<'static, ()> {
    WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The store's lock, taken from the operating system on `store.lock` in
/// its root: every process that takes it waits for the one holding it, so
/// a hide never rewrites `hidden.json` over another's tombstone, and a
/// rewrite sees no append of a lock-taking writer. The file is created
/// once and stays; the lock itself leaves nothing behind.
fn lock_store(root: &Path) -> io::Result<File> {
    create_private_dir(root)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(root.join(LOCK))?;
    file.lock()?;
    Ok(file)
}

/// What the store takes: a prompt with text, not a `/command`.
fn worth_capturing(text: &str) -> bool {
    !(identity::trim(text).is_empty() || record::is_likely_command(text))
}

/// Remember a prompt just sent from `cwd`.
pub(super) fn capture(cwd: &Path, text: &str) {
    if !worth_capturing(text) {
        return;
    }
    let stores = super::roots::stores();
    let environment = pi_rpc::backend().env(core_policy::ENV);
    capture_in(&stores, cwd, text, super::now_ms(), environment.as_deref());
}

/// Capture writes only to the Gentle Shell store, and only while the
/// capture preference is on. `environment` is the value of
/// `GENTLE_PI_HISTORY_CAPTURE`; `stores.shell.config` is the folder of
/// `history-capture.json`, which both stores share.
fn capture_in(stores: &Stores, cwd: &Path, text: &str, now_ms: u64, environment: Option<&str>) {
    // The preference comes first, as the extension's per-prompt gate: with
    // capture off nothing of the store is touched, not the migration and the
    // seed `append_capture` starts with.
    if !policy::resolve_with(&stores.shell.config, environment).enabled {
        return;
    }
    let _ = append_capture(&stores.shell.store, cwd, &stores.shell.agent, text, now_ms);
}

/// The folder's entry in the registry first, then one line in this app's
/// own file for the folder.
fn append_capture(
    root: &Path,
    cwd: &Path,
    agent: &Path,
    text: &str,
    now_ms: u64,
) -> io::Result<()> {
    // What the extension's writer does before its first line: the legacy
    // stores move once, the folder is seeded once.
    init::before_capture(root, cwd, agent);
    let _lock = lock_store(root)?;
    let _guard = WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_registry_entry(root, cwd)?;
    let path = capture_file(&project_dir(root, cwd));
    append_bytes(&path, record::capture_line(text, now_ms).as_bytes())
}

/// This app's own file for the folder, named once per launch: starting the
/// app must not litter files, so the first capture creates it.
pub(super) fn capture_file(dir: &Path) -> PathBuf {
    static LAUNCH_MS: OnceLock<u64> = OnceLock::new();
    let launch = LAUNCH_MS.get_or_init(super::now_ms);
    dir.join(format!("capture-{}-{launch}.jsonl", std::process::id()))
}

/// Append one line to a file only this user can read, in a folder only
/// this user can open.
fn append_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    append_with(path, |file| file.write_all(bytes))
}

/// The same with the write of `write`, which starts from an append handle.
fn append_with(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    // A failed write leaves what it wrote: a torn line the next record
    // would join, so the handle goes first and the tail is cut.
    if let Err(err) = write(&mut file) {
        drop(file);
        trim_torn_tail(path);
        return Err(err);
    }
    Ok(())
}

/// A folder tree only this user can open.
pub(super) fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// The folder's name in the store: the first 16 hex characters of the
/// SHA-256 of its real path, so two spellings of one folder meet; the path
/// as given when it cannot be resolved.
fn project_hash(cwd: &Path) -> String {
    hash_path(cwd, 16)
}

/// The same at 24 characters, for the rare collision.
fn project_hash_long(cwd: &Path) -> String {
    hash_path(cwd, 24)
}

fn hash_path(cwd: &Path, chars: usize) -> String {
    let canonical = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    sha256_hex(path_key(&canonical).as_bytes())[..chars].to_string()
}

/// The text a folder is hashed by: its path, without the verbatim prefix
/// (`\\?\`) Windows gives a resolved long path, so the key is the one the
/// extension's side computes from the plain spelling. Pure, to be tested
/// on every platform.
fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn project_dir(root: &Path, cwd: &Path) -> PathBuf {
    root.join(PROJECTS).join(project_hash(cwd))
}

/// `registry.json`: each hash and the folder it names.
fn read_registry(root: &Path) -> Vec<(String, String)> {
    let Ok(raw) = fs::read_to_string(root.join(REGISTRY)) else {
        return Vec::new();
    };
    let Ok(Value::Object(fields)) = serde_json::from_str(&raw) else {
        return Vec::new();
    };
    fields
        .into_iter()
        .filter_map(|(key, value)| value.as_str().map(|value| (key, value.to_string())))
        .collect()
}

/// Make sure the registry names this folder. A hash already naming another
/// folder is a collision: that one moves to a 24-character key, so both
/// keep their name.
fn ensure_registry_entry(root: &Path, cwd: &Path) -> io::Result<()> {
    let hash = project_hash(cwd);
    let folder = cwd.to_string_lossy().to_string();
    let mut data = read_registry(root);
    if data
        .iter()
        .any(|(key, value)| key == &hash && value == &folder)
    {
        return Ok(());
    }
    if data.iter().any(|(_, value)| value == &folder) {
        return Ok(());
    }
    match data.iter().position(|(key, _)| key == &hash) {
        Some(at) => {
            let other = data[at].1.clone();
            data[at] = (hash, folder);
            data.push((project_hash_long(Path::new(&other)), other));
        }
        None => data.push((hash, folder)),
    }
    write_registry(root, &data)
}

fn write_registry(root: &Path, data: &[(String, String)]) -> io::Result<()> {
    create_private_dir(root)?;
    replace_private(&root.join(REGISTRY), &registry_text(data))
}

/// The file as the extension writes it: two-space indents and a final newline.
fn registry_text(data: &[(String, String)]) -> String {
    if data.is_empty() {
        return String::from("{}\n");
    }
    let lines: Vec<String> = data
        .iter()
        .map(|(key, value)| format!("  {}: {}", json_text(key), json_text(value)))
        .collect();
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

fn json_text(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// A store line as the extension writes an entry: `v`, `text`, then `ts` when it has one.
pub(super) fn entry_line(v: f64, text: &str, ts: Option<f64>) -> String {
    let mut line = String::from("{\"v\":");
    line.push_str(&v.to_string());
    line.push_str(",\"text\":");
    line.push_str(&serde_json::to_string(text).unwrap_or_default());
    if let Some(ts) = ts {
        line.push_str(",\"ts\":");
        line.push_str(&ts.to_string());
    }
    line.push_str("}\n");
    line
}

/// The valid lines of a store file, oldest first; a file that cannot be
/// read holds none, and a byte that is not UTF-8 spoils only its line, as
/// in the extension.
pub(super) fn read_records(path: &Path) -> Vec<record::Record> {
    records_of(&String::from_utf8_lossy(
        &fs::read(path).unwrap_or_default(),
    ))
}

/// The valid lines of a store file's text, oldest first.
pub(super) fn records_of(text: &str) -> Vec<record::Record> {
    text.split('\n').filter_map(record::parse_line).collect()
}

/// One store file as the readers see it.
pub(super) struct StoreFile {
    pub(super) mtime_ms: f64,
    pub(super) entries: Vec<Entry>,
}

/// A file's age in milliseconds; 0 when it cannot be known.
pub(super) fn mtime_ms(path: &Path) -> f64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |age| age.as_secs_f64() * 1000.0)
}

/// The `*.jsonl` files of a folder, each with its valid lines, newest
/// first by age; a folder that cannot be read holds none.
pub(super) fn list_files(dir: &Path) -> Vec<StoreFile> {
    try_list_files(dir).unwrap_or_default()
}

/// The same, saying when the folder cannot be read.
fn try_list_files(dir: &Path) -> io::Result<Vec<StoreFile>> {
    let mut files: Vec<StoreFile> = jsonl_files(dir)?
        .into_iter()
        .map(|path| read_file(&path))
        .collect();
    files.sort_by(|a, b| {
        b.mtime_ms
            .partial_cmp(&a.mtime_ms)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(files)
}

/// The `*.jsonl` files directly inside a folder, by name.
fn jsonl_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    paths.sort();
    Ok(paths)
}

fn read_entries(path: &Path) -> Vec<Entry> {
    read_records(path)
        .into_iter()
        .map(|parsed| Entry {
            text: parsed.text,
            ts: parsed.ts,
        })
        .collect()
}

/// One file of the store, as the readers see it.
pub(super) fn read_file(path: &Path) -> StoreFile {
    StoreFile {
        mtime_ms: mtime_ms(path),
        entries: read_entries(path),
    }
}

/// The files in the order of a drain: by their newest prompt, then by
/// their age, the empty ones left out.
pub(super) fn in_drain_order(files: Vec<StoreFile>) -> Vec<StoreFile> {
    drain::sort_for_drain(
        files,
        |file| drain::file_sort_key(&file.entries, file.mtime_ms),
        |file| file.entries.is_empty(),
    )
}

/// The files of every project folder, and how many of them (the list of
/// projects included) could not be read; one that is gone holds none.
fn project_files(root: &Path) -> (Vec<PathBuf>, usize) {
    let mut failed = 0;
    let entries = match fs::read_dir(root.join(PROJECTS)) {
        Ok(entries) => entries,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                failed += 1;
            }
            return (Vec::new(), failed);
        }
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            paths.extend(listed(&entry.path(), &mut failed));
        }
    }
    (paths, failed)
}

/// The `*.jsonl` files of a folder a sweep has to look into: one that is
/// gone holds none, and one that cannot be read counts in `failed`, for
/// the sweep never checked it.
fn listed(dir: &Path, failed: &mut usize) -> Vec<PathBuf> {
    match jsonl_files(dir) {
        Ok(paths) => paths,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(_) => {
            *failed += 1;
            Vec::new()
        }
    }
}

/// The carry files beside the global seed (`history-global.jsonl.carry-*`),
/// by name; a root that cannot be read counts in `failed`.
fn carry_paths(root: &Path, failed: &mut usize) -> Vec<PathBuf> {
    let carry_prefix = format!("{}.carry-", init::GLOBAL_SEED);
    listed(root, failed)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&carry_prefix))
        })
        .collect()
}

/// The files newest first, by their newest prompt then their age (files
/// with the same newest prompt keep the order of their age), the empty
/// ones left out.
fn by_recency(mut files: Vec<StoreFile>) -> Vec<StoreFile> {
    files.sort_by(|a, b| {
        b.mtime_ms
            .partial_cmp(&a.mtime_ms)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    in_drain_order(files)
}

/// Every file the global scope lists, in the order of the extension: the
/// files of every project folder of every store, in drain order across
/// the stores (a folder that cannot be read holds none), then the carry
/// files of every store's global seed, newest first, then the global
/// seeds themselves, the newer first, whatever their age.
pub(super) fn global_files(roots: &[&Path]) -> Vec<StoreFile> {
    let mut projects = Vec::new();
    let mut carries = Vec::new();
    let mut seeds = Vec::new();
    for root in roots {
        projects.extend(
            project_files(root)
                .0
                .into_iter()
                .map(|path| read_file(&path)),
        );
        carries.extend(
            carry_paths(root, &mut 0)
                .into_iter()
                .map(|path| read_file(&path)),
        );
        let seed = root.join(init::GLOBAL_SEED);
        if seed.is_file() {
            seeds.push(read_file(&seed));
        }
    }
    let mut files = by_recency(projects);
    files.extend(by_recency(carries));
    files.extend(by_recency(seeds));
    files
}
/// `hidden.json`: the keys of deleted prompts, when the file can be trusted.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Hidden {
    Trusted(HashSet<String>),
    Untrusted,
}

/// What a sweep of the store did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Sweep {
    pub files: usize,
    pub removed: usize,
    pub failed: usize,
}

/// A folder that cannot
/// be listed was never checked, so it counts as a failure; a file that
/// cannot be read or rewritten is counted, and one that is gone is skipped.
pub(super) fn sweep(root: &Path, scope: Scope, cwd: &Path, text: &str) -> Sweep {
    // The store's lock first, then this process's: nothing lands between
    // the listing and the rewrites. A store that cannot be locked is one
    // that could not be checked.
    let Ok(_lock) = lock_store(root) else {
        return Sweep {
            failed: 1,
            ..Sweep::default()
        };
    };
    let _guard = lock_writes();
    let mut failed = 0;
    let files = files_of(root, scope, cwd, &mut failed);
    let mut sweep = sweep_unlocked(files, &identity::identity(text));
    sweep.failed += failed;
    sweep
}

/// The files a sweep of `scope` covers: the folder's own, or every folder's
/// with the global seed and its carries. A folder that cannot be listed
/// counts in `failed`.
fn files_of(root: &Path, scope: Scope, cwd: &Path, failed: &mut usize) -> Vec<PathBuf> {
    match scope {
        Scope::Project => listed(&project_dir(root, cwd), failed),
        Scope::Global => {
            let (mut files, unlisted) = project_files(root);
            *failed += unlisted;
            files.extend(carry_paths(root, failed));
            let seed = root.join(init::GLOBAL_SEED);
            if seed.is_file() {
                files.push(seed);
            }
            files
        }
    }
}

/// Whether a store holds a prompt, from a reading alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Held {
    Yes,
    No,
    /// A folder could not be listed: never taken for empty.
    Unlisted,
}

/// Whether the store holds `text` in `scope`. Nothing is written: for a
/// store this app does not rewrite, whose files another program owns.
pub(super) fn holds(root: &Path, scope: Scope, cwd: &Path, text: &str) -> Held {
    let mut failed = 0;
    let files = files_of(root, scope, cwd, &mut failed);
    if failed > 0 {
        return Held::Unlisted;
    }
    let key = identity::identity(text);
    for path in &files {
        // A file that cannot be read may hold the prompt, as a sweep counts it.
        let Ok(bytes) = fs::read(path) else {
            return Held::Unlisted;
        };
        let records = records_of(&String::from_utf8_lossy(&bytes));
        if records
            .iter()
            .any(|entry| identity::identity(&entry.text) == key)
        {
            return Held::Yes;
        }
    }
    Held::No
}

#[cfg(test)]
/// [`sweep_unlocked`] under [`WRITES`].
fn sweep_paths(paths: Vec<PathBuf>, key: &str) -> Sweep {
    with_writes(|| sweep_unlocked(paths, key))
}

/// Sweep each file; a missing one is skipped and any other failure counted.
/// The caller holds [`WRITES`].
fn sweep_unlocked(paths: Vec<PathBuf>, key: &str) -> Sweep {
    let mut sweep = Sweep::default();
    for path in paths {
        match sweep_file(&path, key) {
            Ok(0) => {}
            Ok(removed) => {
                sweep.files += 1;
                sweep.removed += removed;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => sweep.failed += 1,
        }
    }
    sweep
}

/// Remove the lines of the file whose prompt has the identity `key`, by
/// one rewrite; every other line, a malformed one included, stays as it
/// was. Nothing is written when nothing is removed. What was appended to
/// the old file after the snapshot is carried into the new one through
/// the handle that still reads the old inode.
/// A last line without its newline counts as a line when it parses.
fn sweep_file(path: &Path, key: &str) -> io::Result<usize> {
    let mut old = fs::File::open(path)?;
    let mut snapshot = Vec::new();
    old.read_to_end(&mut snapshot)?;
    let mut complete = snapshot
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    // The listing parses a last line without its newline, so it is swept
    // like any other; only a tail that does not parse stays a torn line.
    if record::parse_line(&String::from_utf8_lossy(&snapshot[complete..])).is_some() {
        complete = snapshot.len();
    }
    let mut kept = Vec::new();
    let mut removed = 0;
    let head = String::from_utf8_lossy(&snapshot[..complete]);
    for line in head.split('\n') {
        if line.is_empty() {
            continue;
        }
        match record::parse_line(line) {
            Some(parsed) if identity::identity(&parsed.text) == key => removed += 1,
            _ => kept.push(line),
        }
    }
    if removed == 0 {
        return Ok(0);
    }
    let mut text = kept.join("\n");
    if !kept.is_empty() {
        text.push('\n');
    }
    replace_private(path, &text)?;
    let mut carried = Vec::new();
    old.seek(SeekFrom::Start(complete as u64))?;
    old.read_to_end(&mut carried)?;
    if !carried.is_empty() {
        carry(path, &carried)?;
    }
    Ok(removed)
}

/// Bytes appended to the old inode after its rewrite: into the new file,
/// or, when that fails, into a carry file beside it after its torn last
/// line is trimmed. Fails when neither could be written, so the caller
/// counts the prompt as not recovered.
fn carry(path: &Path, carried: &[u8]) -> io::Result<()> {
    if append_bytes(path, carried).is_ok() {
        return Ok(());
    }
    trim_torn_tail(path);
    let mut text = carried.to_vec();
    if text.last().is_some_and(|byte| *byte != b'\n') {
        text.push(b'\n');
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".carry-{}-{}.jsonl",
        std::process::id(),
        super::now_ms()
    ));
    super::write_new_private(&path.with_file_name(name), &text)
}

/// Cut what follows the last complete line of the file.
fn trim_torn_tail(path: &Path) {
    let Ok(mut file) = fs::OpenOptions::new().read(true).write(true).open(path) else {
        return;
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return;
    }
    let complete = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    if complete < bytes.len() {
        let _ = file.set_len(complete as u64);
    }
}

/// Hide `text` for good: its key goes to the end of `hidden.json`,
/// written atomically and for this user alone. Fails while the file
/// cannot be trusted, so a hidden prompt never resurfaces.
pub(super) fn hide(root: &Path, text: &str) -> io::Result<()> {
    let mut keys = hidden_list(root)?;
    let key = identity::tombstone_key(&sha256_hex(identity::identity(text).as_bytes()));
    identity::hide_key(&mut keys, key);
    let _lock = lock_store(root)?;
    // The extension takes no lock: a tombstone it wrote since the first
    // read is merged here, under the lock and just before the rename.
    merge_added(&mut keys, &hidden_list(root)?);
    let written = serde_json::to_string(&keys).unwrap_or_default();
    replace_private(&root.join(HIDDEN), &written)
}

/// Add to `keys` every key of `latest` it lacks, in `latest`'s order.
fn merge_added(keys: &mut Vec<String>, latest: &[String]) {
    for key in latest {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
}

/// `hidden.json` as written, oldest first; `Err` when it cannot be read
/// or is not an array, as the extension's `readHiddenPrompts` does. An
/// entry that is not a key is skipped; the next write leaves it out.
fn hidden_list(root: &Path) -> io::Result<Vec<String>> {
    let raw = match fs::read_to_string(root.join(HIDDEN)) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(io::Error::other("the hide list cannot be read")),
    };
    let Value::Array(items) = serde_json::from_str(&raw)
        .or_else(|_| serde_json::from_str(&replace_lone_surrogates(&raw)))
        .map_err(|_| io::Error::other("the hide list is not an array"))?
    else {
        return Err(io::Error::other("the hide list is not an array"));
    };
    Ok(items
        .into_iter()
        .filter_map(|item| {
            item.as_str()
                .filter(|key| !key.is_empty())
                .map(str::to_string)
        })
        .collect())
}

/// `raw` with every lone surrogate escape replaced by `\ufffd`, scanned
/// escape by escape: a high surrogate (`\uD800`–`\uDBFF`) followed at
/// once by a low one (`\uDC00`–`\uDFFF`) is a pair, kept as it is; a
/// high one without a low one after it, or a low one without a high one
/// before it, is lone. The parser refuses a lone escape.
fn replace_lone_surrogates(raw: &str) -> String {
    const ESCAPE: usize = 6;
    const HIGH: std::ops::RangeInclusive<u32> = 0xD800..=0xDBFF;
    const LOW: std::ops::RangeInclusive<u32> = 0xDC00..=0xDFFF;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        // An escaped backslash: two bytes, and what follows them is no
        // escape of this string's.
        if bytes[at..].starts_with(b"\\\\") {
            out.extend_from_slice(&bytes[at..at + 2]);
            at += 2;
            continue;
        }
        let code = escape_at(&bytes[at..]);
        let pair = code.is_some_and(|code| {
            HIGH.contains(&code)
                && escape_at(&bytes[at + ESCAPE..]).is_some_and(|low| LOW.contains(&low))
        });
        let lone = match code {
            Some(code) if LOW.contains(&code) => true,
            Some(code) if HIGH.contains(&code) => !pair,
            _ => false,
        };
        if pair {
            out.extend_from_slice(&bytes[at..at + 2 * ESCAPE]);
            at += 2 * ESCAPE;
        } else if lone {
            out.extend_from_slice(b"\\ufffd");
            at += ESCAPE;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// The code of the `\uXXXX` escape `bytes` starts with.
fn escape_at(bytes: &[u8]) -> Option<u32> {
    const ESCAPE: usize = 6;
    bytes
        .get(..ESCAPE)
        .filter(|head| head.starts_with(b"\\u"))
        .and_then(|head| std::str::from_utf8(&head[2..]).ok())
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
}

/// `hidden.json`: the keys of deleted prompts, when the file can be trusted.
pub(super) fn read_hidden(root: &Path) -> Hidden {
    match hidden_list(root) {
        Ok(keys) => Hidden::Trusted(keys.into_iter().collect()),
        Err(_) => Hidden::Untrusted,
    }
}

/// Whether a tombstone hides `text`.
pub(super) fn is_hidden(hidden: &HashSet<String>, text: &str) -> bool {
    identity::is_hidden(hidden, text, |key| sha256_hex(key.as_bytes()))
}

/// What a compaction of a folder's files did: how many files merged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Compacted {
    pub merged: usize,
}

/// Compact the store of the folder at `cwd` as the extension does when a
/// session of that folder ends (`store.ts`): past the thresholds, the
/// oldest files beyond the newest [`gc::KEEP_NEWEST`] merge into one
/// `compact-<pid>-<ms>.jsonl`, oldest first, without the hidden prompts and
/// with a malformed line as it was; the seed and the writer's own file
/// `own` never merge. Nothing happens below the thresholds, with fewer
/// than two files to merge, or while the hide list cannot be trusted;
/// nothing here fails a caller.
pub(super) fn compact(root: &Path, cwd: &Path, own: &Path) -> Compacted {
    let dir = project_dir(root, cwd);
    let Ok(paths) = jsonl_files(&dir) else {
        return Compacted::default();
    };
    let files: Vec<StoreFile> = paths.iter().map(|path| read_file(path)).collect();
    let entries: usize = files.iter().map(|file| file.entries.len()).sum();
    if !gc::triggered(files.len(), entries, gc::FILE_THRESHOLD, gc::LINE_THRESHOLD) {
        return Compacted::default();
    }
    let Hidden::Trusted(hidden) = read_hidden(root) else {
        return Compacted::default();
    };
    let seed = dir.join(init::SEED);
    let names: Vec<String> = paths
        .iter()
        .map(|path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let stats: Vec<gc::FileStat<'_>> = files
        .iter()
        .zip(&paths)
        .zip(&names)
        .map(|((file, path), name)| gc::FileStat {
            name,
            key: drain::file_sort_key(&file.entries, file.mtime_ms),
            entries: file.entries.len(),
            keep: *path == seed || *path == *own,
        })
        .collect();
    let tail = gc::merge_tail(&stats, gc::KEEP_NEWEST);
    if tail.len() < 2 {
        return Compacted::default();
    }
    let tail: Vec<PathBuf> = tail.iter().map(|file| dir.join(file.name)).collect();
    // Nothing merges while another lock-taking writer is at the folder.
    let Ok(_lock) = lock_store(root) else {
        return Compacted::default();
    };
    Compacted {
        merged: compact_files(&dir, tail, &hidden),
    }
}

/// Merge the claimed files into one compact file, oldest first. A claim
/// is a file under its `gc` name, which every reader still drains while
/// it lasts; a file that cannot be opened or claimed is left alone.
fn compact_files(dir: &Path, tail: Vec<PathBuf>, hidden: &HashSet<String>) -> usize {
    let _guard = WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let stamp = format!("{}-{}", std::process::id(), super::now_ms());
    let mut claimed = Vec::new();
    for path in tail {
        let Ok(old) = fs::File::open(&path) else {
            continue;
        };
        let claim = sibling(&path, format!(".gc-{stamp}.jsonl"));
        if fs::rename(&path, &claim).is_err() {
            continue;
        }
        claimed.push((claim, old));
    }
    if claimed.is_empty() {
        return 0;
    }
    let compact = dir.join(format!("compact-{stamp}.jsonl"));
    let mut merged = String::new();
    let mut consumed = Vec::with_capacity(claimed.len());
    for (_, old) in &claimed {
        let Ok(snapshot) = read_all(old, 0) else {
            return 0;
        };
        let complete = last_line_end(&snapshot);
        merged.push_str(&keep_visible_lines(
            &String::from_utf8_lossy(&snapshot[..complete]),
            hidden,
        ));
        consumed.push(complete);
    }
    if replace_private(&compact, &merged).is_err() {
        return 0;
    }
    for ((claim, old), used) in claimed.iter().zip(&mut consumed) {
        let carried = carry_complete_lines(old, used, &compact, hidden).is_ok()
            && fs::remove_file(claim).is_ok();
        if !carried {
            continue;
        }
        carry_over(old, *used, &compact, claim, hidden);
    }
    claimed.len()
}

/// Lines appended to the claimed file since its snapshot, the complete
/// ones, go into the compact file; `used` moves past them.
fn carry_complete_lines(
    old: &File,
    used: &mut usize,
    compact: &Path,
    hidden: &HashSet<String>,
) -> io::Result<()> {
    let late = read_all(old, *used as u64)?;
    let complete = last_line_end(&late);
    if complete == 0 {
        return Ok(());
    }
    let kept = keep_visible_lines(&String::from_utf8_lossy(&late[..complete]), hidden);
    append_bytes(compact, kept.as_bytes())?;
    *used += complete;
    Ok(())
}

/// What was appended after the last complete line a carry took: into the
/// compact file with a newline of its own, or back under the claim's name
/// when that fails, so nothing of it is lost.
fn carry_over(old: &File, used: usize, compact: &Path, claim: &Path, hidden: &HashSet<String>) {
    let Ok(late) = read_all(old, used as u64) else {
        return;
    };
    if late.is_empty() {
        return;
    }
    let mut text = String::from_utf8_lossy(&late).into_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    if append_bytes(compact, keep_visible_lines(&text, hidden).as_bytes()).is_err() {
        let _ = super::write_new_private(claim, &late);
    }
}

/// The lines of `text` worth keeping, each with its newline: a malformed
/// line as it was, a hidden prompt not at all.
fn keep_visible_lines(text: &str, hidden: &HashSet<String>) -> String {
    let mut kept = String::new();
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        if record::parse_line(line).is_some_and(|parsed| is_hidden(hidden, &parsed.text)) {
            continue;
        }
        kept.push_str(line);
        kept.push('\n');
    }
    kept
}

/// The rest of the file from `at`, through a handle that keeps reading
/// the inode it opened.
fn read_all(from: &File, at: u64) -> io::Result<Vec<u8>> {
    let mut reader = from;
    reader.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Where the last complete line of `bytes` ends.
fn last_line_end(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1)
}

/// The file beside `path` whose name is its name and `suffix".
fn sibling(path: &Path, suffix: impl AsRef<std::ffi::OsStr>) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gentle_core::prompt_history::policy as core_policy;
    use gentle_core::prompt_history::policy::{Policy, serialize_preference};
    use gentle_core::prompt_history::roots::Roots;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gs-history-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn only_a_prompt_with_text_is_stored() {
        assert!(worth_capturing("Fix the test"));
        assert!(!worth_capturing("   "), "blank");
        assert!(!worth_capturing("/history"), "a command");
    }

    #[test]
    fn a_folder_is_named_by_its_real_path() {
        let dir = temp("hash");
        let project = dir.join("project");
        fs::create_dir_all(&project).unwrap();
        let hash = project_hash(&project);
        assert_eq!(hash.len(), 16);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&project, dir.join("link")).unwrap();
            assert_eq!(
                project_hash(&dir.join("link")),
                hash,
                "two spellings of one folder"
            );
        }
        let gone = dir.join("gone");
        assert_eq!(
            project_hash(&gone),
            sha256_hex(gone.to_string_lossy().as_bytes())[..16].to_string(),
            "the path as given when it cannot be resolved"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_capture_names_the_folder_and_appends_one_private_line() {
        let root = temp("capture-root");
        let project = temp("capture-project");
        let agent = temp("capture-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&project).unwrap();
        append_capture(&root, &project, &agent, "Fix the test", 5).unwrap();
        append_capture(&root, &project, &agent, "Ship it", 6).unwrap();
        let dir = project_dir(&root, &project);
        let mut files: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        files.sort();
        assert_eq!(files.len(), 1, "one file per launch and folder");
        let stored = fs::read_to_string(dir.join(&files[0])).unwrap();
        let lines: Vec<&str> = stored.split('\n').filter(|line| !line.is_empty()).collect();
        assert_eq!(
            lines,
            [
                r#"{"v":1,"text":"Fix the test","ts":5}"#,
                r#"{"v":1,"text":"Ship it","ts":6}"#
            ]
        );
        assert_eq!(
            fs::read_to_string(root.join(REGISTRY)).unwrap(),
            format!(
                "{{\n  \"{}\": {}\n}}\n",
                project_hash(&project),
                json_text(&project.to_string_lossy())
            ),
            "the extension's pretty registry"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&dir.join(&files[0])), 0o600);
        }
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&project).unwrap();
        fs::remove_dir_all(&agent).unwrap();
    }

    /// Two stores over temporary folders, Pi's and the Gentle Shell one,
    /// sharing a preference folder with capture on.
    fn two_stores(name: &str, same: bool) -> (Stores, PathBuf, PathBuf, PathBuf) {
        let pi = temp(&format!("{name}-pi"));
        let shell = if same {
            pi.clone()
        } else {
            temp(&format!("{name}-shell"))
        };
        let pi_agent = temp(&format!("{name}-pi-agent"));
        let shell_agent = if same {
            pi_agent.clone()
        } else {
            temp(&format!("{name}-shell-agent"))
        };
        let config = temp(&format!("{name}-config"));
        fs::create_dir_all(&pi).unwrap();
        fs::create_dir_all(&pi_agent).unwrap();
        fs::create_dir_all(&shell_agent).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join(core_policy::FILE),
            serialize_preference(Policy::On),
        )
        .unwrap();
        let roots = |store: &Path, agent: &Path| Roots {
            store: store.to_path_buf(),
            sessions: store.join("sessions"),
            agent: agent.to_path_buf(),
            config: config.clone(),
        };
        let stores = Stores {
            pi: roots(&pi, &pi_agent),
            shell: roots(&shell, &shell_agent),
        };
        (stores, pi, shell, config)
    }

    fn stored_texts(root: &Path, cwd: &Path) -> Vec<String> {
        list_files(&project_dir(root, cwd))
            .iter()
            .flat_map(|file| file.entries.iter().map(|entry| entry.text.clone()))
            .collect()
    }

    #[test]
    fn a_capture_goes_to_the_gentle_shell_store_only() {
        let (stores, pi, shell, config) = two_stores("two-stores", false);
        let project = temp("two-stores-project");
        fs::create_dir_all(&project).unwrap();

        capture_in(&stores, &project, "Fix the test", 5, None);

        assert_eq!(
            stored_texts(&shell, &project),
            ["Fix the test"],
            "the line lands under the shell store's project folder"
        );
        assert_eq!(read_registry(&shell).len(), 1, "with its registry entry");
        assert!(
            !project_dir(&pi, &project).exists(),
            "the Pi store gets no project folder"
        );
        assert!(
            !pi.join(REGISTRY).exists(),
            "the Pi store gets no registry entry"
        );
        for dir in [pi, shell, config, project] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    const LEGACY_LINES: &str = "editor-history.jsonl";
    const OFF: &str = r#"{"schema":"gentle-pi.history-capture/v1","policy":"off"}"#;

    /// Every folder `two_stores` made under `name`.
    /// The folder `temp` names, left as it is.
    fn path_of(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("gs-history-store-{name}-{}", std::process::id()))
    }

    fn every_dir(name: &str) -> Vec<PathBuf> {
        [
            path_of(&format!("{name}-pi")),
            path_of(&format!("{name}-shell")),
            path_of(&format!("{name}-pi-agent")),
            path_of(&format!("{name}-shell-agent")),
            path_of(&format!("{name}-config")),
            path_of(&format!("{name}-project")),
        ]
        .to_vec()
    }

    /// A capture into a store nobody wrote to yet, whose legacy folder holds
    /// one line and whose preference folder holds `preference` (none: no
    /// file).
    struct Fresh {
        shell: PathBuf,
        agent: PathBuf,
        config: PathBuf,
        project: PathBuf,
        dirs: Vec<PathBuf>,
    }

    fn capture_fresh(name: &str, preference: Option<&str>, environment: Option<&str>) -> Fresh {
        let (stores, _, _, config) = two_stores(name, false);
        let project = temp(&format!("{name}-project"));
        fs::create_dir_all(&project).unwrap();
        let shell = stores.shell.store.clone();
        let file = config.join(core_policy::FILE);
        match preference {
            Some(text) => {
                fs::write(&file, text).unwrap_or_else(|err| panic!("{}: {err}", file.display()))
            }
            None => {
                fs::remove_file(&file).unwrap_or_else(|err| panic!("{}: {err}", file.display()))
            }
        }
        let agent = stores.shell.agent.clone();
        fs::create_dir_all(agent.join("sessions")).unwrap();
        fs::write(agent.join(LEGACY_LINES), legacy_line()).unwrap();

        capture_in(&stores, &project, "Sent from the app", 7, environment);

        Fresh {
            shell,
            agent,
            config,
            project,
            dirs: every_dir(name),
        }
    }

    /// The line a v1 store held, as the seed writes one.
    fn legacy_line() -> String {
        entry_line(1.0, "from the TUI", None)
    }

    fn remove_all(dirs: Vec<PathBuf>) {
        for dir in dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }

    /// Nothing of the store was touched: no registry, no project folder, no
    /// seed, and the legacy line stays where it was for a launch that
    /// captures.
    fn assert_untouched(fresh: &Fresh, preference: Option<&str>) {
        let Fresh {
            shell,
            agent,
            config,
            ..
        } = fresh;
        assert!(!shell.join(REGISTRY).exists(), "no registry");
        assert!(!shell.join(PROJECTS).exists(), "no project folder");
        assert!(!shell.join(init::GLOBAL_SEED).exists(), "no seed");
        let legacy = agent.join(LEGACY_LINES);
        assert_eq!(
            fs::read_to_string(&legacy).unwrap(),
            legacy_line(),
            "the legacy line is not moved"
        );
        assert!(
            !sibling(&legacy, ".imported").exists(),
            "the legacy line is not archived"
        );
        assert_eq!(
            fs::read_to_string(config.join(core_policy::FILE))
                .ok()
                .as_deref(),
            preference,
            "the preference file is neither written nor changed"
        );
    }

    #[test]
    fn a_capture_with_the_preference_on_records_the_prompt() {
        let fresh = capture_fresh("on", Some(&serialize_preference(Policy::On)), None);
        assert_eq!(
            stored_texts(&fresh.shell, &fresh.project),
            ["Sent from the app"],
            "explicit opt-in records the prompt"
        );
        assert_eq!(read_registry(&fresh.shell).len(), 1);
        remove_all(fresh.dirs);
    }

    #[test]
    fn a_capture_with_the_preference_off_leaves_a_fresh_store_untouched() {
        let fresh = capture_fresh("off", Some(OFF), None);
        assert_untouched(&fresh, Some(OFF));
        remove_all(fresh.dirs);
    }

    #[test]
    fn a_capture_with_no_preference_leaves_a_fresh_store_untouched() {
        let fresh = capture_fresh("missing", None, None);
        assert_untouched(&fresh, None);
        remove_all(fresh.dirs);
    }

    #[test]
    fn a_capture_with_a_malformed_preference_leaves_a_fresh_store_untouched() {
        let fresh = capture_fresh("malformed", Some("{not the preference"), None);
        assert_untouched(&fresh, Some("{not the preference"));
        remove_all(fresh.dirs);
    }

    #[test]
    fn the_environment_decides_over_the_preference() {
        let on = capture_fresh("env-on", None, Some("1"));
        assert_eq!(
            stored_texts(&on.shell, &on.project),
            ["Sent from the app"],
            "the variable turns capture on without a file"
        );
        let saved = serialize_preference(Policy::On);
        let off = capture_fresh("env-off", Some(&saved), Some("off"));
        assert_untouched(&off, Some(&saved));
        remove_all(on.dirs);
        remove_all(off.dirs);
    }

    #[test]
    fn a_capture_over_one_store_for_both_homes_lands_once() {
        let (stores, root, _, config) = two_stores("one-store", true);
        let project = temp("one-store-project");
        fs::create_dir_all(&project).unwrap();

        capture_in(&stores, &project, "Fix the test", 5, None);

        assert_eq!(stored_texts(&root, &project), ["Fix the test"]);
        assert_eq!(read_registry(&root).len(), 1);
        for dir in [root, config, project] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_collision_moves_the_other_folder_to_a_longer_key() {
        let root = temp("registry-root");
        let a = temp("registry-a");
        let b = temp("registry-b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let key = project_hash(&a);
        write_registry(&root, &[(key.clone(), b.to_string_lossy().to_string())]).unwrap();
        ensure_registry_entry(&root, &a).unwrap();
        let data = read_registry(&root);
        assert!(
            data.contains(&(key.clone(), a.to_string_lossy().to_string())),
            "the new folder takes the short key"
        );
        assert!(
            data.contains(&(project_hash_long(&b), b.to_string_lossy().to_string())),
            "the earlier one keeps its name under 24 characters"
        );
        ensure_registry_entry(&root, &a).unwrap();
        assert_eq!(read_registry(&root).len(), 2, "idempotent");
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            1,
            "only the registry remains: a temporary file never lingers"
        );
        for dir in [root, a, b] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn the_global_scope_lists_every_folder_then_the_carries_then_the_seed() {
        let root = std::env::temp_dir().join(format!("gs-history-global-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (folder, file, text, ts) in [
            ("a", "capture.jsonl", "older", 10.0),
            ("b", "seed.jsonl", "newer", 20.0),
        ] {
            let dir = root.join(PROJECTS).join(folder);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(file), entry_line(1.0, text, Some(ts))).unwrap();
        }
        fs::write(root.join(PROJECTS).join("a").join("empty.jsonl"), "").unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("history-global.jsonl.carry-1-2.jsonl"),
            entry_line(1.0, "carried", Some(30.0)),
        )
        .unwrap();
        fs::write(
            root.join(init::GLOBAL_SEED),
            entry_line(1.0, "global", Some(40.0)),
        )
        .unwrap();

        let texts: Vec<String> = global_files(&[&root])
            .iter()
            .map(|file| file.entries[0].text.clone())
            .collect();

        assert_eq!(texts, ["newer", "older", "carried", "global"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_global_scope_keeps_the_tiers_across_two_stores() {
        let a = temp("tiers-a");
        let b = temp("tiers-b");
        for (root, file, text, ts) in [
            (&a, "projects/one/capture.jsonl", "a project", 10.0),
            (&b, "projects/two/capture.jsonl", "b project", 5.0),
            (&a, "history-global.jsonl.carry-1-1.jsonl", "a carry", 100.0),
            (&b, "history-global.jsonl.carry-2-2.jsonl", "b carry", 200.0),
            (&a, init::GLOBAL_SEED, "a seed", 300.0),
            (&b, init::GLOBAL_SEED, "b seed", 50.0),
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, entry_line(1.0, text, Some(ts))).unwrap();
        }

        let texts: Vec<String> = global_files(&[&a, &b])
            .iter()
            .map(|file| file.entries[0].text.clone())
            .collect();

        assert_eq!(
            texts,
            [
                "a project",
                "b project",
                "b carry",
                "a carry",
                "a seed",
                "b seed"
            ],
            "each tier across both stores, newest first inside the tier"
        );
        fs::remove_dir_all(&a).unwrap();
        fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn a_sweep_removes_every_copy_keeps_the_rest_and_never_deletes_a_file() {
        let root = temp("sweep-root");
        let cwd = temp("sweep-cwd");
        let dir = project_dir(&root, &cwd);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("capture.jsonl");
        fs::write(
            &file,
            [
                entry_line(1.0, "go", Some(1.0)),
                "not json\n".to_string(),
                entry_line(1.0, "  GO ", Some(2.0)),
                entry_line(1.0, "stay", Some(3.0)),
            ]
            .concat(),
        )
        .unwrap();
        let only = dir.join("only.jsonl");
        fs::write(&only, entry_line(1.0, "go", Some(4.0))).unwrap();
        let untouched = dir.join("untouched.jsonl");
        fs::write(&untouched, entry_line(1.0, "stay", Some(5.0))).unwrap();
        let before = fs::read(&untouched).unwrap();

        let swept = sweep(&root, Scope::Project, &cwd, "Go");

        assert_eq!(
            swept,
            Sweep {
                files: 2,
                removed: 3,
                failed: 0
            }
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            ["not json\n".to_string(), entry_line(1.0, "stay", Some(3.0))].concat(),
            "a malformed line stays as it was"
        );
        assert_eq!(
            fs::read_to_string(&only).unwrap(),
            "",
            "an emptied file stays"
        );
        assert_eq!(fs::read(&untouched).unwrap(), before);
        for dir in [root, cwd] {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_missing_file_is_skipped_and_one_that_cannot_be_read_is_counted() {
        let root = temp("count-root");
        fs::create_dir_all(root.join("folder.jsonl")).unwrap();
        let gone = root.join("gone.jsonl");
        fs::write(&gone, entry_line(1.0, "x", Some(1.0))).unwrap();

        let swept = sweep_paths(
            vec![root.join("missing.jsonl"), root.join("folder.jsonl"), gone],
            identity::identity("x").as_str(),
        );

        assert_eq!(
            swept,
            Sweep {
                files: 1,
                removed: 1,
                failed: 1
            }
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn bytes_appended_after_a_rewrite_are_carried_into_the_file_or_beside_it() {
        let root = temp("carry-root");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("capture.jsonl");
        fs::write(&file, entry_line(1.0, "kept", Some(1.0))).unwrap();

        carry(&file, b"late\n").unwrap();

        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            [entry_line(1.0, "kept", Some(1.0)), "late\n".to_string()].concat()
        );
        let blocked = root.join("as-folder.jsonl");
        fs::create_dir_all(&blocked).unwrap();

        carry(&blocked, b"torn").unwrap();

        let carried: Vec<PathBuf> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.to_string_lossy().contains(".carry-"))
            .collect();
        assert_eq!(carried.len(), 1);
        assert_eq!(
            fs::read_to_string(&carried[0]).unwrap(),
            "torn\n",
            "a carry file ends with a newline"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hiding_moves_its_key_last_and_refuses_a_file_it_cannot_trust() {
        let root = temp("hide-root");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(HIDDEN),
            serde_json::to_string(&["plain key", "sha256:old"]).unwrap(),
        )
        .unwrap();

        hide(&root, "My prompt").unwrap();
        hide(&root, "Other").unwrap();
        hide(&root, "my   PROMPT").unwrap();

        let written = fs::read_to_string(root.join(HIDDEN)).unwrap();
        let keys: Vec<String> = serde_json::from_str(&written).unwrap();
        let mine = identity::tombstone_key(&sha256_hex(b"my prompt"));
        let other = identity::tombstone_key(&sha256_hex(b"other"));
        assert_eq!(
            keys,
            vec![
                "plain key".to_string(),
                "sha256:old".to_string(),
                other,
                mine
            ]
        );
        assert!(!written.ends_with(char::from(10)), "compact, no newline");
        let Hidden::Trusted(hidden) = read_hidden(&root) else {
            panic!("trusted")
        };
        assert!(is_hidden(&hidden, "MY prompt"));

        fs::write(root.join(HIDDEN), "{not an array").unwrap();
        assert!(hide(&root, "anything").is_err());
        assert_eq!(
            fs::read_to_string(root.join(HIDDEN)).unwrap(),
            "{not an array",
            "an untrusted file is never rewritten"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_past_the_thresholds_is_compacted_oldest_first() {
        let root = temp("gc-root");
        fs::create_dir_all(&root).unwrap();
        let cwd = temp("gc-cwd");
        let dir = project_dir(&root, &cwd);
        fs::create_dir_all(&dir).unwrap();
        let own = capture_file(&dir);
        fs::write(&own, entry_line(1.0, "mine", Some(9000.0))).unwrap();
        fs::write(dir.join(init::SEED), "seeded").unwrap();
        for n in 0..52 {
            let mut lines = entry_line(1.0, &format!("prompt {n:02}"), Some(n as f64 + 1.0));
            if n == 3 {
                lines.push_str(&entry_line(1.0, "Hidden one", Some(0.5)));
            }
            if n == 5 {
                lines.push_str("not json\n");
            }
            fs::write(dir.join(format!("capture-{n:02}.jsonl")), lines).unwrap();
        }
        fs::write(
            root.join(HIDDEN),
            serde_json::to_string(&["hidden one"]).unwrap(),
        )
        .unwrap();

        let compacted = compact(&root, &cwd, &own);

        assert_eq!(compacted.merged, 42, "the oldest beyond the newest ten");
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names.len(),
            13,
            "ten kept, the seed, the own file, one compact file"
        );
        assert!(
            names.iter().all(|name| !name.contains(".gc-")),
            "no claim is left"
        );
        assert!(names.iter().any(|name| name == "seed.jsonl"));
        assert!(
            names
                .iter()
                .any(|name| name == own.file_name().unwrap().to_str().unwrap())
        );
        for n in 0..42 {
            assert!(
                !names
                    .iter()
                    .any(|name| *name == format!("capture-{n:02}.jsonl"))
            );
        }
        for n in 42..52 {
            assert!(
                names
                    .iter()
                    .any(|name| *name == format!("capture-{n:02}.jsonl"))
            );
        }
        let compact_name = names
            .iter()
            .find(|name| name.starts_with("compact-"))
            .unwrap();
        let text = fs::read_to_string(dir.join(compact_name)).unwrap();
        let first = entry_line(1.0, "prompt 00", Some(1.0));
        let last = entry_line(1.0, "prompt 41", Some(42.0));
        assert!(text.starts_with(&first), "oldest first");
        assert!(text.ends_with(&last), "the newest merged last");
        assert!(!text.contains("prompt 42"));
        assert!(
            !text.contains("Hidden one"),
            "a hidden prompt is not carried over"
        );
        assert!(
            text.contains("not json\n"),
            "a malformed line is kept as it was"
        );
        for dir in [root, cwd] {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn below_the_thresholds_or_with_an_untrusted_hide_list_nothing_moves() {
        let root = temp("quiet-root");
        fs::create_dir_all(&root).unwrap();
        let cwd = temp("quiet-cwd");
        let dir = project_dir(&root, &cwd);
        fs::create_dir_all(&dir).unwrap();
        for n in 0..3 {
            fs::write(
                dir.join(format!("capture-{n}.jsonl")),
                entry_line(1.0, &format!("prompt {n}"), Some(n as f64 + 1.0)),
            )
            .unwrap();
        }
        let own = capture_file(&dir);

        assert_eq!(compact(&root, &cwd, &own).merged, 0);

        fs::write(root.join(HIDDEN), "{not an array").unwrap();
        for n in 3..60 {
            fs::write(
                dir.join(format!("capture-{n}.jsonl")),
                entry_line(1.0, &format!("prompt {n}"), Some(n as f64 + 1.0)),
            )
            .unwrap();
        }
        assert_eq!(
            compact(&root, &cwd, &own).merged,
            0,
            "untrusted: nothing moves"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 60);
        for dir in [root, cwd] {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn late_complete_lines_are_carried_and_a_torn_tail_is_kept_as_it_was() {
        let root = temp("late-root");
        fs::create_dir_all(&root).unwrap();
        let claimed = root.join("capture.jsonl");
        let head = [
            entry_line(1.0, "first", Some(1.0)),
            entry_line(1.0, "second", Some(2.0)),
        ]
        .concat();
        let late = [entry_line(1.0, "late", Some(3.0)), "{torn".to_string()].concat();
        fs::write(&claimed, [head.as_str(), late.as_str()].concat()).unwrap();
        let compact = root.join("compact.jsonl");
        fs::write(&compact, &head).unwrap();
        let hidden = HashSet::new();
        let old = fs::File::open(&claimed).unwrap();
        let mut used = head.len();

        carry_complete_lines(&old, &mut used, &compact, &hidden).unwrap();
        carry_over(&old, used, &compact, &claimed, &hidden);

        assert_eq!(
            fs::read_to_string(&compact).unwrap(),
            [head.as_str(), late.as_str(), "\n"].concat()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_with_an_invalid_byte_still_lists_its_other_lines() {
        let root = temp("utf8-root");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("capture.jsonl");
        let mut bytes = entry_line(1.0, "first", Some(1.0)).into_bytes();
        bytes.extend_from_slice(b"\"v\":1,\"text\":\"t\xFForn\"\n");
        bytes.extend_from_slice(entry_line(1.0, "last", Some(2.0)).as_bytes());
        fs::write(&file, bytes).unwrap();

        let texts: Vec<String> = read_records(&file)
            .into_iter()
            .map(|record| record.text)
            .collect();

        assert_eq!(texts, ["first", "last"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn files_with_the_same_newest_prompt_keep_the_order_of_their_age() {
        let root = temp("tie-root");
        for (folder, file, text, age) in [
            ("a", "one.jsonl", "older file", 10),
            ("b", "two.jsonl", "newer file", 20),
        ] {
            let path = root.join(PROJECTS).join(folder).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, entry_line(1.0, text, Some(5.0))).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(age))
                .unwrap();
        }

        let texts: Vec<String> = global_files(&[root.as_path()])
            .iter()
            .map(|file| file.entries[0].text.clone())
            .collect();

        assert_eq!(texts, ["newer file", "older file"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_windows_verbatim_path_is_hashed_like_its_plain_spelling() {
        let plain = Path::new(r"C:\repo");

        assert_eq!(project_hash(Path::new(r"\\?\C:\repo")), project_hash(plain));
        assert_eq!(path_key(Path::new(r"\\?\C:\repo")), r"C:\repo");
        assert_eq!(path_key(plain), r"C:\repo");
        assert_eq!(
            path_key(Path::new(r"\\?\UNC\server\share\repo")),
            r"\\server\share\repo"
        );
        assert_eq!(
            path_key(Path::new("/repo")),
            "/repo",
            "a POSIX path as it is"
        );
    }

    #[test]
    fn a_prompt_appended_while_a_sweep_rewrites_the_file_is_not_lost() {
        let root = temp("race-root");
        let cwd = temp("race-cwd");
        let agent = temp("race-agent");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        append_capture(&root, &cwd, &agent, "go", 0).unwrap();
        let file = capture_file(&project_dir(&root, &cwd));
        let key = identity::identity("go");
        const ROUNDS: usize = 300;

        let writer = {
            let (root, cwd, agent) = (root.clone(), cwd.clone(), agent.clone());
            std::thread::spawn(move || {
                for n in 0..ROUNDS {
                    append_capture(&root, &cwd, &agent, &format!("late {n}"), n as u64).unwrap();
                }
            })
        };
        for _ in 0..ROUNDS {
            append_bytes(&file, record::capture_line("go", 0).as_bytes()).unwrap();
            sweep_paths(vec![file.clone()], &key);
        }
        writer.join().unwrap();
        sweep_paths(vec![file], &key);

        let texts = stored_texts(&root, &cwd);
        assert_eq!(texts.len(), ROUNDS, "every appended prompt is kept");
        assert!(texts.iter().all(|text| text.starts_with("late ")));
        for dir in [root, cwd, agent] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_recovery_that_cannot_write_reports_failure() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = temp("recovery-root");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("capture.jsonl");
        fs::write(&file, entry_line(1.0, "kept", Some(1.0))).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();

        let result = carry(&file, b"late\n");

        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err(), "the recovery is reported, not dropped");
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            1,
            "nothing could be written"
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            entry_line(1.0, "kept", Some(1.0))
        );
        fs::remove_dir_all(&root).unwrap();
    }

    fn key_of(text: &str) -> String {
        identity::tombstone_key(&sha256_hex(identity::identity(text).as_bytes()))
    }

    #[cfg(unix)]
    #[test]
    fn a_file_a_reading_cannot_read_is_unlisted_never_empty() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = temp("holds-unreadable");
        let cwd = temp("holds-unreadable-cwd");
        let dir = project_dir(&root, &cwd);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("capture.jsonl");
        fs::write(&file, entry_line(1.0, "prompt", Some(1.0))).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();

        let held = holds(&root, Scope::Project, &cwd, "prompt");

        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            held,
            Held::Unlisted,
            "a file nobody can read is not taken for empty"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// The names under dir, sorted, files and folders alike.
    fn entries_of(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn holds_reads_alone_and_creates_nothing() {
        let missing = temp("holds-missing");
        assert_eq!(
            holds(
                &missing,
                Scope::Project,
                Path::new("holds-nowhere"),
                "prompt"
            ),
            Held::No
        );
        assert!(
            !missing.exists(),
            "a store that is not there is not created by a reading"
        );

        let root = temp("holds-present");
        let cwd = temp("holds-cwd");
        let dir = project_dir(&root, &cwd);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capture.jsonl"),
            entry_line(1.0, "held prompt", Some(1.0)),
        )
        .unwrap();
        let root_before = entries_of(&root);
        let dir_before = entries_of(&dir);

        assert_eq!(holds(&root, Scope::Project, &cwd, "HELD prompt"), Held::Yes);
        assert_eq!(holds(&root, Scope::Project, &cwd, "another"), Held::No);

        assert!(!root.join(LOCK).exists(), "a reading takes no lock file");
        assert_eq!(entries_of(&root), root_before, "nothing lands in the root");
        assert_eq!(entries_of(&dir), dir_before, "nothing lands in the folder");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_a_reading_cannot_list_is_unlisted_never_empty() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = temp("holds-shut");
        let cwd = temp("holds-shut-cwd");
        let dir = project_dir(&root, &cwd);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capture.jsonl"),
            entry_line(1.0, "prompt", Some(1.0)),
        )
        .unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();

        let held = holds(&root, Scope::Project, &cwd, "prompt");

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            held,
            Held::Unlisted,
            "a folder nobody can list is not empty"
        );
        assert!(!root.join(LOCK).exists(), "and the reading takes no lock");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_store_that_cannot_be_locked_fails_its_sweep_and_hide_and_compacts_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let parent = temp("locked-out");
        fs::create_dir_all(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o500)).unwrap();
        let root = parent.join("store");
        let cwd = temp("locked-out-cwd");

        let swept = sweep(&root, Scope::Project, &cwd, "prompt");
        let hidden = hide(&root, "prompt");
        let own = capture_file(&project_dir(&root, &cwd));
        let compacted = compact(&root, &cwd, &own);

        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            swept,
            Sweep {
                files: 0,
                removed: 0,
                failed: 1
            },
            "a store that cannot be locked was never checked"
        );
        assert!(hidden.is_err(), "the hide says it could not");
        assert_eq!(compacted, Compacted::default(), "nothing merges");
        assert_eq!(
            fs::read_dir(&parent).unwrap().count(),
            0,
            "nothing could be written"
        );
        fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn keys_added_since_a_read_are_merged_in_their_own_order() {
        let mut keys = vec!["own".to_string(), "first".to_string()];

        merge_added(
            &mut keys,
            &[
                "first".to_string(),
                "added".to_string(),
                "later".to_string(),
            ],
        );

        assert_eq!(
            keys,
            ["own", "first", "added", "later"],
            "a key read twice stays once, a new one goes to the end"
        );
    }

    #[test]
    fn a_hide_waits_for_a_lock_another_process_holds_and_keeps_its_tombstone() {
        let root = temp("held-lock");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(HIDDEN), "[]").unwrap();
        // Another process: its own handle to the lock file, held while its
        // delete writes its tombstone.
        let other = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(LOCK))
            .unwrap();
        other.lock().unwrap();
        let holder = {
            let root = root.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let written = format!("[{}]", serde_json::to_string(&key_of("other")).unwrap());
                replace_private(&root.join(HIDDEN), &written).unwrap();
                drop(other);
            })
        };

        hide(&root, "mine").unwrap();

        holder.join().unwrap();
        assert_eq!(
            fs::read_to_string(root.join(HIDDEN)).unwrap(),
            format!(
                "[{},{}]",
                serde_json::to_string(&key_of("mine")).unwrap(),
                serde_json::to_string(&key_of("other")).unwrap()
            ),
            "the hide took the lock after the other, and its tombstone is merged"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_is_for_this_user_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = temp("private-lock");
        fs::create_dir_all(&root).unwrap();

        drop(lock_store(&root).unwrap());

        let path = root.join(LOCK);
        assert!(path.is_file(), "the lock lives in the store's root");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn concurrent_hides_of_distinct_prompts_keep_every_tombstone() {
        let root = temp("concurrent-hides");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(HIDDEN), "[]").unwrap();
        const THREADS: usize = 8;
        const EACH: usize = 25;

        let threads: Vec<_> = (0..THREADS)
            .map(|n| {
                let root = root.clone();
                std::thread::spawn(move || {
                    for i in 0..EACH {
                        hide(&root, &format!("prompt {n}-{i}")).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let Hidden::Trusted(hidden) = read_hidden(&root) else {
            panic!("trusted")
        };
        for n in 0..THREADS {
            for i in 0..EACH {
                assert!(
                    is_hidden(&hidden, &format!("prompt {n}-{i}")),
                    "prompt {n}-{i} keeps its tombstone"
                );
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_hide_list_skips_what_is_not_a_key_and_stays_trusted() {
        let root = temp("mixed-hidden");
        fs::create_dir_all(&root).unwrap();

        fs::write(root.join(HIDDEN), "[123]").unwrap();
        assert_eq!(read_hidden(&root), Hidden::Trusted(HashSet::new()));

        fs::write(root.join(HIDDEN), r#"["a", 123]"#).unwrap();
        let Hidden::Trusted(hidden) = read_hidden(&root) else {
            panic!("trusted")
        };
        assert_eq!(hidden, HashSet::from(["a".to_string()]));

        // The next write drops the entry that is not a key.
        hide(&root, "prompt").unwrap();
        let Hidden::Trusted(hidden) = read_hidden(&root) else {
            panic!("trusted")
        };
        assert_eq!(hidden.len(), 2);
        assert!(hidden.contains("a"));

        fs::write(root.join(HIDDEN), "{}").unwrap();
        assert_eq!(read_hidden(&root), Hidden::Untrusted);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_append_leaves_no_torn_line_for_the_next_one_to_join() {
        let root = temp("torn-root");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("capture.jsonl");
        let head = entry_line(1.0, "first", Some(1.0));
        fs::write(&file, &head).unwrap();

        let result = append_with(&file, |file| {
            file.write_all(b"{\"v\":1,\"text\":\"sec")?;
            Err::<(), _>(io::Error::other("short write"))
        });

        assert!(result.is_err(), "the failure is the caller's");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            head,
            "the torn line is trimmed away"
        );
        append_bytes(&file, entry_line(1.0, "second", Some(2.0)).as_bytes()).unwrap();
        assert_eq!(
            read_records(&file)
                .into_iter()
                .map(|record| record.text)
                .collect::<Vec<_>>(),
            ["first", "second"],
            "the next record stands on its own line"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_lone_surrogate_escape_in_the_hide_list_reads_as_its_replacement() {
        let root = temp("lone-surrogate");
        fs::create_dir_all(&root).unwrap();

        fs::write(root.join(HIDDEN), r#"["\ud83dabc"]"#).unwrap();
        assert_eq!(
            read_hidden(&root),
            Hidden::Trusted(HashSet::from(["\u{fffd}abc".to_string()])),
            "trusted, with the lossy key"
        );
        assert_eq!(
            fs::read_to_string(root.join(HIDDEN)).unwrap(),
            r#"["\ud83dabc"]"#,
            "the reader rewrites nothing"
        );

        fs::write(root.join(HIDDEN), r#"["\ud83d\ude00", "abc"]"#).unwrap();
        assert_eq!(
            read_hidden(&root),
            Hidden::Trusted(HashSet::from(["\u{1f600}".to_string(), "abc".to_string()])),
            "a surrogate pair is left alone"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_surrogate_pair_survives_the_rewrite_next_to_a_lone_surrogate() {
        assert_eq!(
            replace_lone_surrogates(r#""\ud83d\ude00""#),
            r#""\ud83d\ude00""#,
            "a well-formed pair stays as it is"
        );
        assert_eq!(
            replace_lone_surrogates(r#""\ud83d\ud83dabc""#),
            r#""\ufffd\ufffdabc""#,
            "a high surrogate without a low one is lone"
        );

        let root = temp("paired-surrogate");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(HIDDEN), r#"["\ud83dabc", "\ud83d\ude00"]"#).unwrap();
        assert_eq!(
            read_hidden(&root),
            Hidden::Trusted(HashSet::from([
                "\u{fffd}abc".to_string(),
                "\u{1f600}".to_string()
            ])),
            "the lone escape is replaced, the pair beside it stays"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// Inside a JSON string, `\\` is one backslash and what follows is six
    /// plain characters, not an escape: the repair must leave it alone, or
    /// it rewrites a tombstone that was never broken.
    #[test]
    fn an_escaped_backslash_before_a_surrogate_spelling_is_not_an_escape() {
        assert_eq!(
            replace_lone_surrogates(r#""a\\ud83db""#),
            r#""a\\ud83db""#,
            "an escaped backslash followed by the spelling of an escape stays"
        );
        assert_eq!(
            replace_lone_surrogates(r#""a\\\ud83db""#),
            r#""a\\\ufffdb""#,
            "a real lone escape after an escaped backslash is repaired"
        );

        let root = temp("escaped-backslash");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(HIDDEN), r#"["a\\ud83db", "\ud83dabc"]"#).unwrap();
        let expected = HashSet::from(["a\\ud83db".to_string(), "\u{fffd}abc".to_string()]);
        assert_eq!(
            read_hidden(&root),
            Hidden::Trusted(expected.clone()),
            "the literal key is kept as it is, the lone escape is repaired"
        );
        hide(&root, "prompt").unwrap();
        let Hidden::Trusted(hidden) = read_hidden(&root) else {
            panic!("trusted")
        };
        assert_eq!(hidden.len(), 3);
        assert!(
            hidden.contains("a\\ud83db") && hidden.contains("\u{fffd}abc"),
            "a hide after the repair writes both keys back unchanged: {hidden:?}"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn two_temporary_names_never_match() {
        let target = Path::new("/store/registry.json");
        assert_ne!(
            crate::features::prompt_history::temp_name(target),
            crate::features::prompt_history::temp_name(target)
        );
    }
}
