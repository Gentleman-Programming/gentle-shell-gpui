//! Where a repository's review notes live: one JSON file per repository in the
//! app's data dir (`<data>/review-notes/<hash of the canonical root>.json`),
//! never in the working tree. The format and its rules are in
//! `gentle_core::review_notes`.

use std::io;
use std::path::{Path, PathBuf};

use gentle_core::review_notes::{self, Note};

use crate::shared::data_dir;

/// The notes saved for the repository at `root`; none when there is no file
/// or no data dir. A file that can't be read is kept aside, not overwritten.
#[allow(dead_code)] // Used by the annotate slice.
pub fn load(root: &Path) -> Vec<Note> {
    data_dir::app().map_or_else(Vec::new, |dir| load_in(&dir, root))
}

/// Save `notes` as the repository's notes (atomic write).
#[allow(dead_code)] // Used by the annotate slice.
pub fn save(root: &Path, notes: &[Note]) -> io::Result<()> {
    let dir = data_dir::app().ok_or_else(|| io::Error::other("no data directory"))?;
    save_in(&dir, root, notes)
}

fn file_for(dir: &Path, root: &Path) -> PathBuf {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    dir.join("review-notes").join(format!(
        "{}.json",
        review_notes::repo_key_bytes(&path_bytes(&root))
    ))
}

/// The root's native bytes, so non-UTF-8 roots don't collapse into one key.
#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

fn load_in(dir: &Path, root: &Path) -> Vec<Note> {
    let path = file_for(dir, root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        // Content that isn't text can't be notes: keep it aside.
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            keep_aside(&path);
            return Vec::new();
        }
        // Missing, or unreadable right now (permissions, I/O): the file stays
        // where it is; `save_in` refuses to replace it until it reads again.
        Err(_) => return Vec::new(),
    };
    match review_notes::parse(&text) {
        Ok(notes) => notes,
        Err(_) => {
            keep_aside(&path);
            Vec::new()
        }
    }
}

/// Refuse to replace a file that exists but can't be read as notes (it was
/// not loaded, or could not be moved aside): saving would destroy it.
fn guard_existing(path: &Path) -> io::Result<()> {
    match std::fs::read_to_string(path) {
        Ok(text) => review_notes::parse(&text).map(drop).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the existing notes file could not be read as notes and was not set aside",
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Rename a file that can't be read to `<name>.json.corrupt` (numbered when
/// one is already there).
fn keep_aside(path: &Path) {
    let mut target = path.with_extension("json.corrupt");
    let mut n = 1;
    while target.exists() {
        target = path.with_extension(format!("json.corrupt{n}"));
        n += 1;
    }
    let _ = std::fs::rename(path, target);
}

fn save_in(dir: &Path, root: &Path, notes: &[Note]) -> io::Result<()> {
    let path = file_for(dir, root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    guard_existing(&path)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, review_notes::to_json(notes))?;
    std::fs::rename(&temp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gentle_core::review_notes::{Anchor, Side, Status};

    fn note(id: &str) -> Note {
        Note {
            id: id.into(),
            path: Some("a.rs".into()),
            side: Side::Modified,
            lines: None,
            kind: "Nit".into(),
            text: "text".into(),
            anchor: Anchor::default(),
            status: Status::Draft,
            follow_up: None,
            created: 1,
            updated: 1,
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("notes-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_reads_as_no_notes() {
        let dir = temp("missing");
        assert!(load_in(&dir, Path::new("/some/repo")).is_empty());
        assert!(!dir.join("review-notes").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_then_load_round_trips_under_review_notes() {
        let dir = temp("round");
        let root = Path::new("/some/repo");
        save_in(&dir, root, &[note("a"), note("b")]).unwrap();
        assert_eq!(load_in(&dir, root), [note("a"), note("b")]);
        let file = file_for(&dir, root);
        assert_eq!(file.parent().unwrap(), dir.join("review-notes"));
        assert_eq!(file.extension().unwrap(), "json");
        let names: Vec<_> = std::fs::read_dir(dir.join("review-notes"))
            .unwrap()
            .collect();
        assert_eq!(names.len(), 1, "no temp file left behind");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_file_is_kept_aside_and_reads_empty() {
        let dir = temp("corrupt");
        let root = Path::new("/some/repo");
        let file = file_for(&dir, root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{ not json").unwrap();
        assert!(load_in(&dir, root).is_empty());
        assert!(!file.exists());
        let kept = file.with_extension("json.corrupt");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{ not json");
        // A second corrupt file does not overwrite the first.
        std::fs::write(&file, "also bad").unwrap();
        assert!(load_in(&dir, root).is_empty());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{ not json");
        assert!(file.with_extension("json.corrupt1").exists());
        // Saving afterwards starts a fresh file and leaves the kept ones.
        save_in(&dir, root, &[note("a")]).unwrap();
        assert_eq!(load_in(&dir, root).len(), 1);
        assert!(kept.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_newer_version_is_kept_aside_not_overwritten() {
        let dir = temp("newer");
        let root = Path::new("/some/repo");
        let file = file_for(&dir, root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{\"version\":99,\"notes\":[]}").unwrap();
        assert!(load_in(&dir, root).is_empty());
        assert!(file.with_extension("json.corrupt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_roots_get_distinct_files() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = temp("nonutf8");
        let a = Path::new(OsStr::from_bytes(b"/repo/\xFF"));
        let b = Path::new(OsStr::from_bytes(b"/repo/\xFE"));
        assert_ne!(file_for(&dir, a), file_for(&dir, b));
        save_in(&dir, a, &[note("a")]).unwrap();
        assert!(load_in(&dir, b).is_empty());
        assert_eq!(load_in(&dir, a), [note("a")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_is_not_quarantined_and_is_not_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("unreadable");
        let root = Path::new("/some/repo");
        save_in(&dir, root, &[note("a")]).unwrap();
        let file = file_for(&dir, root);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&file).is_ok() {
            // Running as root: permissions don't apply.
            std::fs::remove_dir_all(dir).unwrap();
            return;
        }
        assert!(load_in(&dir, root).is_empty());
        assert!(file.exists(), "not renamed");
        assert!(!file.with_extension("json.corrupt").exists());
        assert!(save_in(&dir, root, &[note("b")]).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(load_in(&dir, root), [note("a")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_quarantine_blocks_saving_over_the_original() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("noaside");
        let root = Path::new("/some/repo");
        let file = file_for(&dir, root);
        let parent = file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(&file, "{\"version\":99,\"notes\":[]}").unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let writable = std::fs::write(parent.join("probe"), "x").is_ok();
        let loaded = load_in(&dir, root);
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let blocked = save_in(&dir, root, &[note("a")]).is_err();
        if !writable {
            assert!(loaded.is_empty());
            assert!(blocked, "save must not replace the unquarantined original");
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                "{\"version\":99,\"notes\":[]}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saving_one_repo_leaves_the_others_files_untouched() {
        let dir = temp("others");
        let (a, b) = (Path::new("/repo/a"), Path::new("/repo/b"));
        save_in(&dir, a, &[note("a")]).unwrap();
        let before = std::fs::read(file_for(&dir, a)).unwrap();
        save_in(&dir, b, &[note("b1"), note("b2")]).unwrap();
        assert_eq!(std::fs::read(file_for(&dir, a)).unwrap(), before);
        assert_eq!(load_in(&dir, a), [note("a")]);
        assert_eq!(load_in(&dir, b).len(), 2);
        assert_ne!(file_for(&dir, a), file_for(&dir, b));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_path_and_its_canonical_form_share_a_file() {
        let dir = temp("canon");
        let repo = temp("canon-repo");
        let dotted = repo.join(".");
        assert_eq!(file_for(&dir, &repo), file_for(&dir, &dotted));
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(repo).unwrap();
    }
}
