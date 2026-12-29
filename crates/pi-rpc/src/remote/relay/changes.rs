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
/// ([`io::ErrorKind::AlreadyExists`]), one made meanwhile included
/// ([`rename_new`]). A case-only rename on a case-insensitive disk is
/// allowed: both names are the same entry.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        if !same_entry(from, to) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "an entry with that name already exists",
            ));
        }
        // Linux and macOS refuse an entry's own other spelling as taken.
        #[cfg(unix)]
        return fs::rename(from, to);
    }
    rename_new(from, to)
}

/// Rename `from` to `to` in one step that fails when `to` exists
/// ([`io::ErrorKind::AlreadyExists`]), even when it was made just before.
/// On a file system that has no such step (some network and FUSE ones) it
/// is a plain rename, which replaces a file made at `to` since the caller
/// looked.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let (old, new) = (
        CString::new(from.as_os_str().as_bytes())?,
        CString::new(to.as_os_str().as_bytes())?,
    );
    // By number: glibc has the function only since 2.28.
    #[cfg(target_os = "linux")]
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let renamed = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            old.as_ptr(),
            libc::AT_FDCWD,
            new.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } == 0;
    #[cfg(target_os = "macos")]
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let renamed = unsafe { libc::renamex_np(old.as_ptr(), new.as_ptr(), libc::RENAME_EXCL) } == 0;
    if renamed {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP) => fs::rename(from, to),
        _ => Err(error),
    }
}

/// As on the other systems: `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`
/// (which [`fs::rename`] asks for) fails when `to` exists.
#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
    use windows::core::PCWSTR;
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both paths are NUL-terminated and outlive the call.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    // The Win32 code, whose kind `io::Error` knows.
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

/// `path` for a Windows call: NUL-terminated, and verbatim (`\\?\`) when it
/// is too long for a plain one, as [`fs`] passes its own.
#[cfg(windows)]
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt as _;
    let path = std::path::absolute(path)?;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a path can't hold a NUL",
        ));
    }
    let starts = |prefix: &str| wide.iter().copied().take(4).eq(prefix.encode_utf16());
    // A folder's limit, the shortest one.
    if wide.len() >= 248 && !starts(r"\\?\") && !starts(r"\\.\") {
        let share = wide.starts_with(&[u16::from(b'\\'); 2]);
        let (prefix, from) = if share {
            (r"\\?\UNC\", 2)
        } else {
            (r"\\?\", 0)
        };
        wide = prefix.encode_utf16().chain(wide.split_off(from)).collect();
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Move `from` to `to` (which must not exist, and is never replaced),
/// copying across disks.
pub fn move_entry(from: &Path, to: &Path) -> io::Result<()> {
    match rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_all(from, to)?;
            remove_all(from)
        }
        other => other,
    }
}

/// Copy a file, or a folder with everything in it, to `to`. Symlinks are
/// copied as links on Unix. A folder going into itself, through a link too,
/// is refused before anything is made: it would copy its own copy over and
/// over. A device, a pipe or a socket is refused, naming
/// it, and never opened.
pub fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    #[cfg(unix)]
    if meta.file_type().is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if meta.is_dir() {
        if let (Ok(folder), Some(Ok(into))) =
            (fs::canonicalize(from), to.parent().map(fs::canonicalize))
            && into.starts_with(folder)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} can't go into itself", from.display()),
            ));
        }
        // Never more open than the original, and its owner can write in it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
            let mode = meta.permissions().mode() & 0o777 | 0o700;
            fs::DirBuilder::new().mode(mode).create(to)?;
        }
        #[cfg(not(unix))]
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
/// as it is (`fs::copy` would write over it). Only its owner's until it is
/// whole.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let regular = |meta: fs::Metadata| {
        if meta.is_file() {
            return Ok(meta);
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", from.display()),
        ))
    };
    // Checked before it is opened: opening or reading a pipe or a device can
    // wait, or go on, forever. Opened without waiting, and checked again, in
    // case it was swapped meanwhile.
    regular(fs::metadata(from)?)?;
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    let mut source = open.open(from)?;
    let permissions = regular(source.metadata()?)?.permissions();
    let mut copy = new_file(true).open(to)?;
    io::copy(&mut source, &mut copy)?;
    copy.set_permissions(permissions)
}

/// How a new file is opened to be written, never one already there; `private`
/// to its owner from the start, not only once its permissions are set (Unix:
/// elsewhere it takes its folder's).
fn new_file(private: bool) -> OpenOptions {
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    open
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
/// sibling temp file, only its owner's until it is written, that takes the
/// file's permissions and is renamed over it, so a failed write leaves the
/// file as it was. A symlink is followed:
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
        // A new file has nobody's permissions to keep: the usual ones.
        let file = new_file(permissions.is_some()).open(&temp)?;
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

    /// A scratch folder of its own, removed when dropped.
    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gentle-changes-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Two entries renamed, or moved, to the same new name at once: one
    /// takes it and the other is refused and stays, never replacing it.
    #[test]
    fn a_name_taken_meanwhile_is_never_replaced() {
        let scratch = Scratch::new("raced");
        let to = scratch.0.join("wanted");
        for change in [rename, move_entry] {
            for _ in 0..500 {
                let _ = fs::remove_file(&to);
                let start = std::sync::Barrier::new(2);
                let made = std::thread::scope(|scope| {
                    ["a", "b"]
                        .map(|name| {
                            let (from, to, start) = (scratch.0.join(name), &to, &start);
                            fs::write(&from, name).unwrap();
                            scope.spawn(move || {
                                start.wait();
                                change(&from, to)
                            })
                        })
                        .map(|renaming| renaming.join().unwrap())
                });
                let (won, lost) = if made[0].is_ok() {
                    ("a", "b")
                } else {
                    ("b", "a")
                };
                let refused: Vec<_> = made.into_iter().filter_map(Result::err).collect();
                assert_eq!(refused.len(), 1, "both took the name");
                assert_eq!(refused[0].kind(), io::ErrorKind::AlreadyExists);
                assert_eq!(fs::read_to_string(&to).unwrap(), won);
                assert_eq!(fs::read_to_string(scratch.0.join(lost)).unwrap(), lost);
            }
        }
    }

    /// Renaming to the name it has, or to another spelling of it where the
    /// disk takes both for the same entry, isn't refused as taken.
    #[test]
    fn an_entry_never_stands_in_its_own_way() {
        let scratch = Scratch::new("own-way");
        let file = scratch.0.join("Notes.md");
        fs::write(&file, "notes").unwrap();
        rename(&file, &file).unwrap();
        let spelled = scratch.0.join("notes.md");
        rename(&file, &spelled).unwrap();
        let names: Vec<_> = fs::read_dir(&scratch.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["notes.md"]);
        assert_eq!(fs::read_to_string(&spelled).unwrap(), "notes");
    }

    /// A path past Windows' usual limit is renamed as any other, and still
    /// never over another entry.
    #[test]
    fn an_entry_deep_in_folders_is_renamed() {
        let scratch = Scratch::new("deep");
        let deep = (0..6).fold(scratch.0.clone(), |dir, _| dir.join("d".repeat(50)));
        fs::create_dir_all(&deep).unwrap();
        let (from, to) = (deep.join("a"), deep.join("b"));
        fs::write(&from, "a").unwrap();
        rename_new(&from, &to).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "a");
        fs::write(&from, "another").unwrap();
        let refused = rename_new(&from, &to).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&to).unwrap(), "a");
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> io::Result<u32> {
        use std::os::unix::fs::PermissionsExt as _;
        Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o777)
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A save's temporary file is only its owner's while it is written, and
    /// has the file's own permissions when it takes its place; a new file
    /// gets the ones any new file here gets.
    #[cfg(unix)]
    #[test]
    fn a_save_is_never_more_open_than_the_file() {
        let scratch = Scratch::new("private-save");
        let temp = || {
            fs::read_dir(&scratch.0)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.to_string_lossy().ends_with(".saving"))
                .expect("a temporary file")
        };
        for own in [0o600, 0o640, 0o644, 0o755] {
            let path = scratch.0.join(format!("{own:o}"));
            fs::write(&path, "old").unwrap();
            set_mode(&path, own);
            atomic_write_if(
                &path,
                |out| {
                    assert_eq!(mode(&temp()).unwrap(), 0o600, "while {own:o} is written");
                    out.write_all(b"new")
                },
                || {
                    assert_eq!(mode(&temp()).unwrap(), own);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "new");
            assert_eq!(mode(&path).unwrap(), own);
        }
        let plain = scratch.0.join("plain");
        fs::write(&plain, "").unwrap();
        let new = scratch.0.join("new");
        atomic_write(&new, |out| out.write_all(b"new")).unwrap();
        assert_eq!(mode(&new).unwrap(), mode(&plain).unwrap());
    }

    /// A copy is only its owner's until it is whole, then has the
    /// original's permissions.
    #[cfg(unix)]
    #[test]
    fn a_copy_is_never_more_open_than_the_file() {
        let scratch = Scratch::new("private-copy");
        let (from, to) = (scratch.0.join("secret"), scratch.0.join("secret copy"));
        // Large enough to be seen while it is copied.
        fs::write(&from, vec![7; 64 << 20]).unwrap();
        for own in [0o600, 0o640] {
            set_mode(&from, own);
            let seen = std::thread::scope(|scope| {
                let copy = scope.spawn(|| copy_all(&from, &to));
                let mut seen = std::collections::BTreeSet::new();
                while !copy.is_finished() {
                    seen.extend(mode(&to));
                }
                copy.join().unwrap().unwrap();
                seen
            });
            assert!(
                seen.iter().all(|mode| [0o600, own].contains(mode)),
                "{own:o} was seen as {seen:?}"
            );
            assert_eq!(mode(&to).unwrap(), own);
            assert_eq!(fs::metadata(&to).unwrap().len(), 64 << 20);
            fs::remove_file(&to).unwrap();
        }
    }

    /// A copied folder is never more open than the original, whose files may
    /// count on it; its owner can always write into the copy.
    #[cfg(unix)]
    #[test]
    fn a_copied_folder_is_never_more_open_than_the_original() {
        let scratch = Scratch::new("private-folder");
        let plain = scratch.0.join("plain");
        fs::create_dir(&plain).unwrap();
        let usual = mode(&plain).unwrap();
        for own in [0o700, 0o750, 0o755, 0o500] {
            let from = scratch.0.join(format!("{own:o}"));
            fs::create_dir_all(from.join("inner")).unwrap();
            fs::write(from.join("inner/a"), "a").unwrap();
            for folder in [&from.join("inner"), &from] {
                set_mode(folder, own);
            }
            let to = scratch.0.join(format!("{own:o} copy"));
            copy_all(&from, &to).unwrap();
            assert_eq!(fs::read_to_string(to.join("inner/a")).unwrap(), "a");
            for folder in [&to.join("inner"), &to] {
                assert_eq!(mode(folder).unwrap(), own & usual | 0o700, "{own:o}");
            }
            // So the scratch folder can be removed.
            for folder in [&from, &from.join("inner")] {
                set_mode(folder, 0o700);
            }
        }
    }

    /// A folder copied into itself through a link, which would copy its own
    /// copy over and over, is refused before anything is made; a link to it
    /// is still copied as a link, and a folder beside it as any other.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_not_copied_into_itself_through_a_link() {
        let scratch = Scratch::new("own-link");
        let folder = scratch.0.join("folder");
        fs::create_dir_all(folder.join("inner")).unwrap();
        fs::write(folder.join("a"), "a").unwrap();
        let (own, inner) = (scratch.0.join("own"), scratch.0.join("deeper"));
        std::os::unix::fs::symlink(&folder, &own).unwrap();
        std::os::unix::fs::symlink(folder.join("inner"), &inner).unwrap();
        for link in [&own, &inner] {
            let refused = copy_all(&folder, &link.join("copy")).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                refused.to_string(),
                format!("{} can't go into itself", folder.display())
            );
            assert!(!link.join("copy").exists());
        }
        copy_all(&own, &own.join("link")).unwrap();
        assert_eq!(fs::read_link(folder.join("link")).unwrap(), folder);
        copy_all(&folder, &scratch.0.join("folder copy")).unwrap();
        assert!(scratch.0.join("folder copy/a").is_file());
    }

    /// A pipe is refused by name without opening it (which would wait for
    /// whoever writes to it), alone or in a folder, and a link to one is
    /// still copied as a link.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_copied_nor_opened() {
        let scratch = Scratch::new("pipe");
        let folder = scratch.0.join("folder");
        fs::create_dir(&folder).unwrap();
        let pipe = folder.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());
        for (from, to) in [(&pipe, "pipe copy"), (&folder, "folder copy")] {
            let to = scratch.0.join(to);
            let (done, copied) = std::sync::mpsc::channel();
            let job = (from.clone(), to.clone());
            std::thread::spawn(move || done.send(copy_all(&job.0, &job.1)));
            let refused = copied
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("it waits on the pipe")
                .unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                refused.to_string(),
                format!("{} is not a regular file", pipe.display())
            );
            assert!(!to.is_file() && !to.join("pipe").exists());
        }
        let link = scratch.0.join("link");
        std::os::unix::fs::symlink(&pipe, &link).unwrap();
        copy_all(&link, &scratch.0.join("link copy")).unwrap();
        assert_eq!(fs::read_link(scratch.0.join("link copy")).unwrap(), pipe);
    }
}
