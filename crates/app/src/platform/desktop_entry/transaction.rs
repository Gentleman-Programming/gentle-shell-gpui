//! Prepare complete files beside their destinations, then move them without replacement.
use super::{conflict, existing};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        loop {
            let path = parent.join(format!(
                ".gentle-launcher-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Only discard our staged output. A backup left after a failed restore must
        // survive, including files we moved aside but could not verify as ours.
        let _ = fs::remove_file(self.0.join("next"));
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) struct Update<'a> {
    path: &'a Path,
    before: Option<&'a [u8]>,
    after: Option<&'a [u8]>,
    scratch: Scratch,
    displaced: bool,
    published: bool,
}

impl<'a> Update<'a> {
    pub(super) fn prepare(
        path: &'a Path,
        before: Option<&'a [u8]>,
        after: Option<&'a [u8]>,
    ) -> io::Result<Self> {
        let parent = path.parent().unwrap();
        if before.is_none() {
            fs::create_dir_all(parent)?;
        }
        let scratch = Scratch::new(parent)?;
        if let Some(bytes) = after {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(scratch.0.join("next"))?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        Ok(Self {
            path,
            before,
            after,
            scratch,
            displaced: false,
            published: false,
        })
    }

    fn backup(&self) -> PathBuf {
        self.scratch.0.join("previous")
    }

    fn apply(&mut self) -> io::Result<()> {
        if let Some(before) = self.before {
            let backup = self.backup();
            move_exclusive(self.path, &backup)?;
            self.displaced = true;
            if existing(&backup)?.as_deref() != Some(before) {
                return Err(conflict(self.path));
            }
        }
        if self.after.is_some() {
            move_exclusive(&self.scratch.0.join("next"), self.path)?;
            self.published = true;
        }
        Ok(())
    }

    fn withdraw(&self) -> io::Result<()> {
        let withdrawn = self.scratch.0.join("withdrawn");
        match move_exclusive(self.path, &withdrawn) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
        match existing(&withdrawn) {
            Ok(Some(bytes)) if Some(bytes.as_slice()) == self.after => fs::remove_file(withdrawn),
            _ => move_exclusive(&withdrawn, self.path),
        }
    }

    fn rollback(&self) -> io::Result<()> {
        let withdraw = if self.published {
            self.withdraw()
        } else {
            Ok(())
        };
        let restore = if self.displaced {
            move_exclusive(&self.backup(), self.path)
        } else {
            Ok(())
        };
        withdraw.and(restore)
    }
}

/// How a transaction ended once every publication succeeded. A cleanup
/// failure means the changes are already committed: callers must not treat
/// it as a failed publication, only surface it as a warning.
#[derive(Debug)]
pub(super) enum Commit {
    Clean,
    CommittedWithCleanupWarning(String),
}

pub(super) fn apply_with_cleanup(
    mut updates: Vec<Update<'_>>,
    remove_backup: &dyn Fn(&Path) -> io::Result<()>,
) -> io::Result<Commit> {
    for index in 0..updates.len() {
        if let Err(error) = updates[index].apply() {
            let mut rollback_errors = Vec::new();
            for update in updates[..=index].iter().rev() {
                if let Err(e) = update.rollback() {
                    rollback_errors.push(format!("{}: {e}", update.scratch.0.display()));
                }
            }
            return if rollback_errors.is_empty() {
                Err(error)
            } else {
                Err(io::Error::other(format!(
                    "{error}; desktop entry rollback incomplete (recovery directories: {})",
                    rollback_errors.join("; ")
                )))
            };
        }
    }
    // All publications succeeded. Only now discard the displaced originals.
    // A failure here cannot unpublish anything; report it as a committed
    // change with a warning instead of an error.
    let mut cleanup_errors = Vec::new();
    for update in updates.iter().filter(|u| u.displaced) {
        let backup = update.backup();
        if let Err(e) = remove_backup(&backup) {
            cleanup_errors.push(format!("{}: {e}", backup.display()));
        }
    }
    if cleanup_errors.is_empty() {
        Ok(Commit::Clean)
    } else {
        Ok(Commit::CommittedWithCleanupWarning(format!(
            "Desktop entry changes applied, but backup cleanup failed: {}",
            cleanup_errors.join("; ")
        )))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let path = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    };
    let (from, to) = (path(from)?, path(to)?);
    // SAFETY: both arguments point to live NUL-terminated path strings.
    let status = unsafe { rename_exclusive(from.as_ptr(), to.as_ptr()) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
unsafe fn rename_exclusive(from: *const std::ffi::c_char, to: *const std::ffi::c_char) -> i32 {
    unsafe extern "C" {
        fn renameat2(
            olddirfd: i32,
            oldpath: *const std::ffi::c_char,
            newdirfd: i32,
            newpath: *const std::ffi::c_char,
            flags: u32,
        ) -> i32;
    }
    const AT_FDCWD: i32 = -100;
    const RENAME_NOREPLACE: u32 = 1;
    // SAFETY: the caller guarantees valid C strings; both paths resolve from the cwd.
    unsafe { renameat2(AT_FDCWD, from, AT_FDCWD, to, RENAME_NOREPLACE) }
}

#[cfg(target_os = "macos")]
unsafe fn rename_exclusive(from: *const std::ffi::c_char, to: *const std::ffi::c_char) -> i32 {
    unsafe extern "C" {
        fn renamex_np(
            from: *const std::ffi::c_char,
            to: *const std::ffi::c_char,
            flags: u32,
        ) -> i32;
    }
    const RENAME_EXCL: u32 = 4;
    // SAFETY: the caller guarantees valid C strings.
    unsafe { renamex_np(from, to, RENAME_EXCL) }
}

#[cfg(windows)]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    fn path(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        wide.push(0);
        Ok(wide)
    }
    let (from, to) = (path(from)?, path(to)?);
    // SAFETY: both buffers are live and NUL-terminated. Zero flags forbid replacement.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
