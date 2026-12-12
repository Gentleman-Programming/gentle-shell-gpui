//! Creating, renaming, moving, copying and trashing files and folders, as
//! the app's Files tree does, and saving a file, as its file pane does:
//! the app changes this computer with these, and a server changes its
//! machine with them for a remote tab's Files, so both follow the same
//! rules. Only a save replaces an existing entry, the file it saves.
//! Blocking I/O: call off the UI thread.

use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// A new empty file or folder, with the folders on the way; never replaces
/// an existing entry.
pub fn create(path: &Path, is_dir: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if is_dir {
        fs::create_dir(path)
    } else {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    }
}

/// Rename in place, refusing to replace another entry
/// ([`io::ErrorKind::AlreadyExists`]). A case-only rename on a
/// case-insensitive disk is allowed: both names are the same entry.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if to != from && fs::symlink_metadata(to).is_ok() && !same_entry(from, to) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "an entry with that name already exists",
        ));
    }
    fs::rename(from, to)
}

/// Move `from` to `to` (which must not exist), copying across disks.
pub fn move_entry(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_all(from, to)?;
            remove_all(from)
        }
        other => other,
    }
}

/// Copy a file, or a folder with everything in it, to `to`. Symlinks are
/// copied as links on Unix.
pub fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    #[cfg(unix)]
    if meta.file_type().is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        copy_file(from, to)
    }
}

/// Copy the file `from` to a new file `to`, with its permissions; an
/// entry already at `to`, even one made since it was looked for, is left
/// as it is (`fs::copy` would write over it).
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let permissions = source.metadata()?.permissions();
    let mut copy = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    io::copy(&mut source, &mut copy)?;
    copy.set_permissions(permissions)
}

/// Into the platform trash (the macOS Trash, the freedesktop trash, the
/// Recycle Bin), so it can be restored.
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut context = ::trash::TrashContext::new();
    // NSFileManager needs no Finder automation permission (and plays no sound).
    #[cfg(target_os = "macos")]
    ::trash::macos::TrashContextExtMacos::set_delete_method(
        &mut context,
        ::trash::macos::DeleteMethod::NsFileManager,
    );
    context.delete(path).map_err(|e| e.to_string())
}

/// Replace the file at `path` with what `write` produces. The bytes go to a
/// sibling temp file that takes the file's permissions and is renamed over
/// it, so a failed write leaves the file as it was. A symlink is followed:
/// the link stays and its target is replaced.
pub fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    atomic_write_if(path, write, || Ok(()))
}

/// [`atomic_write`], asking `still` once everything is written, right
/// before the new file replaces the old one: an `Err` there leaves the file
/// as it was (a save that finds it written meanwhile). The new file's
/// metadata, read from it before it takes the name, so a write landing
/// right after isn't taken for it.
pub fn atomic_write_if(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    still: impl FnOnce() -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let target = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let permissions = match fs::metadata(&target) {
        Ok(meta) if meta.permissions().readonly() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the file is read-only",
            ));
        }
        Ok(meta) => Some(meta.permissions()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
    let temp = target.with_file_name(format!(
        ".{}.{}-{}.saving",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let mut out = BufWriter::new(file);
        write(&mut out)?;
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        let written = file.metadata()?;
        still()?;
        fs::rename(&temp, &target)?;
        Ok(written)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn remove_all(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(unix)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_entry(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_folders_and_refuses_to_rename_over_entries() {
        let dir = std::env::temp_dir().join(format!("gentle-changes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/inner")).unwrap();
        fs::write(dir.join("src/inner/a.rs"), "a").unwrap();
        fs::write(dir.join("b.rs"), "b").unwrap();

        copy_all(&dir.join("src"), &dir.join("src copy")).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("src copy/inner/a.rs")).unwrap(),
            "a"
        );

        // A copy never writes over a file already there.
        fs::write(dir.join("taken.rs"), "mine").unwrap();
        let refused = copy_all(&dir.join("b.rs"), &dir.join("taken.rs")).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(dir.join("taken.rs")).unwrap(), "mine");
        copy_all(&dir.join("b.rs"), &dir.join("b copy.rs")).unwrap();
        assert_eq!(fs::read_to_string(dir.join("b copy.rs")).unwrap(), "b");

        let refused = rename(&dir.join("b.rs"), &dir.join("src")).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(dir.join("b.rs")).unwrap(), "b");
        rename(&dir.join("b.rs"), &dir.join("c.rs")).unwrap();
        assert!(dir.join("c.rs").is_file());

        create(&dir.join("new/deep.rs"), false).unwrap();
        assert!(create(&dir.join("new/deep.rs"), false).is_err());
        move_entry(&dir.join("new"), &dir.join("src/new")).unwrap();
        assert!(dir.join("src/new/deep.rs").is_file());
        fs::remove_dir_all(&dir).unwrap();
    }
}
