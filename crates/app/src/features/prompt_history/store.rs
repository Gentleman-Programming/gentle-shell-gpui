//! The store's files, laid out as the extension lays them out
//! (`store.ts`): `<agent>/history/projects/<hash>/*.jsonl`, one JSON line
//! per prompt, and `registry.json`, naming each hash's folder. Prompts can
//! carry anything pasted into the composer, so the files are for this user
//! alone; and nothing here fails a caller: a capture that cannot be written
//! is dropped, as the extension drops it.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gentle_core::prompt_history::{
    drain::{self, Entry},
    identity, record,
    selector::Scope,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::{init, policy, replace_private};

const PROJECTS: &str = "projects";
const REGISTRY: &str = "registry.json";
const HIDDEN: &str = "hidden.json";

/// What the store takes: a prompt with text, not a `/command`.
fn worth_capturing(text: &str) -> bool {
    !(identity::trim(text).is_empty() || record::is_likely_command(text))
}

/// Remember a prompt just sent from `cwd`, when capture is on. The policy
/// is read per prompt, as the extension reads it, so turning capture off
/// stops new prompts at once; files already stored stay.
pub(super) fn capture(cwd: &Path, text: &str) {
    if !worth_capturing(text) {
        return;
    }
    let roots = super::roots::resolve();
    if !policy::resolve(&roots.config).enabled {
        return;
    }
    let _ = append_capture(&roots.store, cwd, &roots.agent, text, super::now_ms());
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
    ensure_registry_entry(root, cwd)?;
    let path = capture_file(&project_dir(root, cwd));
    append_bytes(&path, record::capture_line(text, now_ms).as_bytes())
}

/// This app's own file for the folder, named once per launch: starting the
/// app must not litter files, so the first capture creates it.
fn capture_file(dir: &Path) -> PathBuf {
    static LAUNCH_MS: OnceLock<u64> = OnceLock::new();
    let launch = LAUNCH_MS.get_or_init(super::now_ms);
    dir.join(format!("capture-{}-{launch}.jsonl", std::process::id()))
}

/// Append one line to a file only this user can read, in a folder only
/// this user can open.
fn append_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
    file.write_all(bytes)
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
    sha256_hex(canonical.to_string_lossy().as_bytes())[..chars].to_string()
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
/// read holds none.
pub(super) fn read_records(path: &Path) -> Vec<record::Record> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .split('\n')
        .filter_map(record::parse_line)
        .collect()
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

/// The files of every project folder. One that cannot be read makes the
/// whole answer fail; a missing list of projects is simply none.
fn project_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let Ok(entries) = fs::read_dir(root.join(PROJECTS)) else {
        return Ok(Vec::new());
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            paths.extend(jsonl_files(&entry.path())?);
        }
    }
    Ok(paths)
}

/// The carry files beside the global seed (`history-global.jsonl.carry-*`),
/// by name.
fn carry_paths(root: &Path) -> Vec<PathBuf> {
    let carry_prefix = format!("{}.carry-", init::GLOBAL_SEED);
    jsonl_files(root)
        .unwrap_or_default()
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&carry_prefix))
        })
        .collect()
}

/// Every file the global scope lists, in the order of the extension: the
/// files of every project folder in drain order (a folder that cannot be
/// read holds none), then the carry files of the global seed in drain
/// order, then the global seed itself, whatever their age.
pub(super) fn global_files(root: &Path) -> Vec<StoreFile> {
    let projects: Vec<PathBuf> = fs::read_dir(root.join(PROJECTS))
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .flat_map(|entry| jsonl_files(&entry.path()).unwrap_or_default())
                .collect()
        })
        .unwrap_or_default();
    let mut files = in_drain_order(projects.into_iter().map(|path| read_file(&path)).collect());
    files.extend(in_drain_order(
        carry_paths(root)
            .into_iter()
            .map(|path| read_file(&path))
            .collect(),
    ));
    let seed = root.join(init::GLOBAL_SEED);
    if seed.is_file() {
        files.push(read_file(&seed));
    }
    files
}
/// `hidden.json`: the keys of deleted prompts, when the file can be trusted.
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

/// Remove every copy of the prompt with the identity of `text` from the
/// files of the scope, one rewrite per file. A file that cannot be
/// listed fails the whole sweep; one that cannot be read or rewritten is
/// counted, and one that is gone is skipped.
pub(super) fn sweep(root: &Path, scope: Scope, cwd: &Path, text: &str) -> io::Result<Sweep> {
    let files = match scope {
        Scope::Project => jsonl_files(&project_dir(root, cwd))?,
        Scope::Global => {
            let mut files = project_files(root)?;
            files.extend(carry_paths(root));
            let seed = root.join(init::GLOBAL_SEED);
            if seed.is_file() {
                files.push(seed);
            }
            files
        }
    };
    Ok(sweep_paths(files, &identity::identity(text)))
}

/// Sweep each file; a missing one is skipped and any other failure counted.
fn sweep_paths(paths: Vec<PathBuf>, key: &str) -> Sweep {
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
fn sweep_file(path: &Path, key: &str) -> io::Result<usize> {
    let mut old = fs::File::open(path)?;
    let mut snapshot = Vec::new();
    old.read_to_end(&mut snapshot)?;
    let complete = snapshot
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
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
        carry(path, &carried);
    }
    Ok(removed)
}

/// Bytes appended to the old inode after its rewrite: into the new file,
/// or, when that fails, into a carry file beside it after its torn last
/// line is trimmed.
fn carry(path: &Path, carried: &[u8]) {
    if append_bytes(path, carried).is_ok() {
        return;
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
    let _ = super::write_new_private(&path.with_file_name(name), &text);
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
    let written = serde_json::to_string(&keys).unwrap_or_default();
    replace_private(&root.join(HIDDEN), &written)
}

/// `hidden.json` as written, oldest first; `Err" when it cannot be read
/// or is not an array of strings.
fn hidden_list(root: &Path) -> io::Result<Vec<String>> {
    let raw = match fs::read_to_string(root.join(HIDDEN)) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(io::Error::other("the hide list cannot be read")),
    };
    let Value::Array(items) = serde_json::from_str(&raw)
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

#[cfg(test)]
mod tests {
    use super::*;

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

        let texts: Vec<String> = global_files(&root)
            .iter()
            .map(|file| file.entries[0].text.clone())
            .collect();

        assert_eq!(texts, ["newer", "older", "carried", "global"]);
        fs::remove_dir_all(&root).unwrap();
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

        let swept = sweep(&root, Scope::Project, &cwd, "Go").unwrap();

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

        carry(&file, b"late\n");

        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            [entry_line(1.0, "kept", Some(1.0)), "late\n".to_string()].concat()
        );
        let blocked = root.join("as-folder.jsonl");
        fs::create_dir_all(&blocked).unwrap();

        carry(&blocked, b"torn");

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
}
