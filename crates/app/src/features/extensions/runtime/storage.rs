//! An extension's private storage on disk: `<state dir>/storage.json`, read
//! once when it starts and written whole, atomically: a new temporary file
//! in the same folder, flushed to disk, then renamed over the old one. A
//! crash mid-save leaves the previous file, never half of one.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use gentle_core::extensions::check_storage;
use serde_json::{Map, Value};

pub(super) const FILE: &str = "storage.json";
pub(super) const CORRUPT: &str = "storage.json.corrupt";

/// What was stored when the extension started.
pub(super) struct Loaded {
    pub map: Map<String, Value>,
    /// Why it starts empty, for the extension's log.
    pub problem: Option<String>,
    /// A file couldn't be read or a bad one set aside: saving would
    /// overwrite it, so the storage stays in memory.
    pub keep_file: bool,
}

/// `dir`'s storage. A file that isn't a JSON object or is over a storage
/// limit is renamed [`CORRUPT`] and the storage starts empty. One that
/// can't be read may be fine (a permission, a busy disk): it stays where it
/// is and the storage starts empty without saving.
pub(super) fn load(dir: &Path) -> Loaded {
    let path = dir.join(FILE);
    let problem = match fs::read(&path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Loaded {
                map: Map::new(),
                problem: None,
                keep_file: false,
            };
        }
        Err(err) => {
            return Loaded {
                map: Map::new(),
                problem: Some(format!(
                    "{FILE} could not be read ({err}): left in place; storage won't be saved, starting empty"
                )),
                keep_file: true,
            };
        }
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(map)) => match check_storage(&map) {
                Ok(()) => {
                    return Loaded {
                        map,
                        problem: None,
                        keep_file: false,
                    };
                }
                Err(err) => format!("{FILE} is over a limit ({err})"),
            },
            Ok(_) => format!("{FILE} is not a JSON object"),
            Err(err) => format!("{FILE} is not valid JSON ({err})"),
        },
    };
    let (note, keep_file) = match fs::rename(&path, dir.join(CORRUPT)) {
        Ok(()) => (format!("kept aside as {CORRUPT}"), false),
        Err(err) => (
            format!("could not keep it aside ({err}); storage won't be saved"),
            true,
        ),
    };
    Loaded {
        map: Map::new(),
        problem: Some(format!("{problem}: {note}, starting empty")),
        keep_file,
    }
}

/// Writes `map` as `dir`'s storage, atomically.
pub(super) fn save(dir: &Path, map: &Map<String, Value>) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let json = serde_json::to_vec(map)?;
    let (temp, mut file) = temp_file(dir)?;
    let written = file
        .write_all(&json)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            fs::rename(&temp, dir.join(FILE))
        });
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// A new file in `dir` no one else has: named for this process and a
/// counter, and created only if nothing has that name (never through a link
/// someone left there).
fn temp_file(dir: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut last = None;
    for _ in 0..16 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".{FILE}.{}.{n}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => last = Some(err),
            Err(err) => return Err(err),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temporary name")))
}
