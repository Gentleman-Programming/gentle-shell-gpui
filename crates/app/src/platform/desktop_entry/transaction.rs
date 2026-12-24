//! Prepare complete files beside their destinations, then move them without replacement.
use super::{conflict, existing};
use crate::platform::move_exclusive;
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

pub(super) fn apply(mut updates: Vec<Update<'_>>) -> io::Result<()> {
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
    let mut cleanup_errors = Vec::new();
    for update in updates.iter().filter(|u| u.displaced) {
        let backup = update.backup();
        if let Err(e) = fs::remove_file(&backup) {
            cleanup_errors.push(format!("{}: {e}", backup.display()));
        }
    }
    if cleanup_errors.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Desktop entry changes applied, but backup cleanup failed: {}",
            cleanup_errors.join("; ")
        )))
    }
}
