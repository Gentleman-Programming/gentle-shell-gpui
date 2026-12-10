//! The store's files, laid out as the extension lays them out
//! (`store.ts`): `<agent>/history/projects/<hash>/*.jsonl`, one JSON line
//! per prompt, and `registry.json`, naming each hash's folder. Prompts can
//! carry anything pasted into the composer, so the files are for this user
//! alone; and nothing here fails a caller: a capture that cannot be written
//! is dropped, as the extension drops it.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gentle_core::prompt_history::{drain::Entry, identity, record};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::{init, policy, replace_private};

const ROOT: &str = "history";
const PROJECTS: &str = "projects";
const REGISTRY: &str = "registry.json";
const HIDDEN: &str = "hidden.json";

/// The store's root and the preference's folder: the homes the backend
/// runs with.
struct Homes {
    agent: PathBuf,
    config: PathBuf,
}

fn homes() -> Homes {
    let homes = pi_rpc::resolve_homes();
    Homes {
        agent: homes.agent,
        config: homes.config,
    }
}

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
    let homes = homes();
    if !policy::resolve(&homes.config).enabled {
        return;
    }
    let _ = append_capture(
        &homes.agent.join(ROOT),
        cwd,
        &homes.agent,
        text,
        super::now_ms(),
    );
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
    append_line(&path, &record::capture_line(text, now_ms))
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
fn append_line(path: &Path, line: &str) -> io::Result<()> {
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
    file.write_all(line.as_bytes())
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
/// first by age.
pub(super) fn list_files(dir: &Path) -> Vec<StoreFile> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<StoreFile> = entries
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .map(|path| StoreFile {
            mtime_ms: mtime_ms(&path),
            entries: read_entries(&path),
        })
        .collect();
    files.sort_by(|a, b| {
        b.mtime_ms
            .partial_cmp(&a.mtime_ms)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    files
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

/// `hidden.json`: the keys of deleted prompts, when the file can be trusted.
pub(super) enum Hidden {
    Trusted(HashSet<String>),
    Untrusted,
}

/// A missing file is the empty set. One that cannot be read, or is not an
/// array of strings, is untrusted: history stays closed until it is
/// restored or removed, so a hidden prompt never resurfaces.
pub(super) fn read_hidden(root: &Path) -> Hidden {
    let raw = match fs::read_to_string(root.join(HIDDEN)) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Hidden::Trusted(HashSet::new()),
        Err(_) => return Hidden::Untrusted,
    };
    let Ok(Value::Array(items)) = serde_json::from_str(&raw) else {
        return Hidden::Untrusted;
    };
    Hidden::Trusted(
        items
            .into_iter()
            .filter_map(|item| {
                item.as_str()
                    .filter(|key| !key.is_empty())
                    .map(str::to_string)
            })
            .collect(),
    )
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
}
