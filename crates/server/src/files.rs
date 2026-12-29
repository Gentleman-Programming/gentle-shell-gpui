//! `fs_list`, `fs_read` and the file changes (`fs_create`, `fs_rename`,
//! `fs_copy`, `fs_delete`): a remote tab's Files reads and changes this
//! machine's folders and files for its owner. A folder lists as the app's
//! tree lists its own (`pi_rpc::remote::relay::listing`), a file reads its
//! first bytes up to the limit asked, and a change is made as the app's
//! tree makes its own (`pi_rpc::remote::relay::changes`), never replacing
//! an existing entry. Blocking I/O: the caller runs each on a thread of
//! its own.

use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use pi_rpc::remote::relay::{
    FOLDER_LIMIT, FS_READ_LIMIT, FsChange, FsEntry, FsFile, FsRefusal, FsStamp, FsWriteRefusal,
    changes, listing,
};

/// The folder `path`'s entries, ignored ones only with `show_ignored`,
/// marked: one past [`FOLDER_LIMIT`] at most, so its answer
/// (`fs_list_result`) says when it was cut; why not when it isn't a folder
/// here or can't be read.
pub fn list(path: &str, show_ignored: bool) -> Result<Vec<FsEntry>, String> {
    let failed = |error: std::io::Error| format!("{path}: {error}");
    let meta = std::fs::metadata(path).map_err(failed)?;
    if !meta.is_dir() {
        return Err(format!("{path} is not a folder"));
    }
    // The listing leaves out what it can't read: a folder it can't read at
    // all would look empty, so it says why instead.
    std::fs::read_dir(path).map_err(failed)?;
    Ok(listing::list_dir(Path::new(path), show_ignored)
        .into_iter()
        .take(FOLDER_LIMIT + 1)
        .map(|entry| FsEntry {
            name: entry.name,
            is_dir: entry.is_dir,
            hidden: entry.hidden,
            ignored: entry.ignored,
        })
        .collect())
}

/// The file `path`'s size, when it was last written and its first `limit`
/// bytes; why not when it isn't a regular file here (a folder, a FIFO, a
/// device or a socket is refused).
pub fn read(path: &str, limit: u64) -> Result<FsFile, String> {
    let failed = |error: std::io::Error| format!("{path}: {error}");
    // Only a regular file, checked before it is opened: opening or reading
    // a FIFO, a device or a socket can wait forever. Opened without
    // waiting, and checked again, in case it was swapped meanwhile.
    regular(path, &std::fs::metadata(path).map_err(failed)?)?;
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    let file = open.open(path).map_err(failed)?;
    let meta = file.metadata().map_err(failed)?;
    regular(path, &meta)?;
    let (data, len, truncated) = first_bytes(file, meta.len(), limit).map_err(failed)?;
    Ok(FsFile {
        len,
        modified: modified(&meta),
        truncated,
        data,
    })
}

/// When the file whose metadata `meta` is was last written, in Unix ms,
/// when the system says.
fn modified(meta: &std::fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|since| since.as_millis() as u64)
}

/// Save `data` as the regular file `path` (a symlink's target), only while
/// it still has the size and last write `expect` says, atomically, as the
/// app's file pane saves; its size and last write after, the saved file's
/// own. A file written since is left as it is, and the refusal says how it
/// is now. Checked before writing and again right before the new file
/// takes its place; a write landing between that and the rename, or into
/// the old file by someone who had it open, isn't noticed. A file larger
/// than a read reads whole ([`FS_READ_LIMIT`]) was never read whole, and
/// isn't saved.
pub fn write(path: &str, data: &[u8], expect: FsStamp) -> Result<FsStamp, FsWriteRefusal> {
    write_then(path, data, expect, || ())
}

/// [`write`], doing `written` once `data` is written, before the last look.
fn write_then(
    path: &str,
    data: &[u8],
    expect: FsStamp,
    written: impl FnOnce(),
) -> Result<FsStamp, FsWriteRefusal> {
    let failed = |error: std::io::Error| FsWriteRefusal {
        message: format!("{path}: {error}"),
        conflict: None,
    };
    if expect.len > FS_READ_LIMIT {
        return Err(FsWriteRefusal {
            message: format!("{path} is larger than {FS_READ_LIMIT} bytes, read only in part"),
            conflict: None,
        });
    }
    let no = |message| FsWriteRefusal {
        message,
        conflict: None,
    };
    // The file looked at is the one replaced, wherever a symlink on the way
    // points by then.
    let resolved = || std::fs::canonicalize(path).unwrap_or_else(|_| Path::new(path).to_path_buf());
    let target = resolved();
    let stamp_now = || -> Result<FsStamp, FsWriteRefusal> {
        let meta = std::fs::metadata(path).map_err(failed)?;
        if resolved() != target {
            return Err(no(format!(
                "{path} leads to another file since it was read"
            )));
        }
        regular(path, &meta).map_err(no)?;
        Ok(FsStamp {
            len: meta.len(),
            modified: modified(&meta),
        })
    };
    let written_since = |now: FsStamp| FsWriteRefusal {
        message: format!("{path} was written since it was read"),
        conflict: Some(now),
    };
    let now = stamp_now()?;
    if now != expect {
        return Err(written_since(now));
    }
    // Why the last look said no, kept for the answer.
    let mut late = None;
    let saved = changes::atomic_write_if(
        &target,
        |out| {
            out.write_all(data)?;
            written();
            Ok(())
        },
        || match stamp_now() {
            Ok(now) if now == expect => Ok(()),
            Ok(now) => {
                late = Some(written_since(now));
                Err(std::io::Error::other("written since it was read"))
            }
            Err(refused) => {
                late = Some(refused);
                Err(std::io::Error::other("gone since it was read"))
            }
        },
    );
    match saved {
        Ok(meta) => Ok(FsStamp {
            len: meta.len(),
            modified: modified(&meta),
        }),
        Err(error) => Err(late.unwrap_or_else(|| failed(error))),
    }
}

/// Make `change` here; why not when it couldn't be made. A delete moves to
/// this machine's trash unless `permanent`; when there is no trash (or it
/// fails) nothing changes and the refusal says `no_trash`.
pub fn change(change: &FsChange) -> Result<(), FsRefusal> {
    let refused = |path: &str, error: std::io::Error| FsRefusal {
        message: format!("{path}: {error}"),
        no_trash: false,
    };
    match change {
        FsChange::Create { path, is_dir } => {
            changes::create(Path::new(path), *is_dir).map_err(|e| refused(path, e))
        }
        FsChange::Rename { from, to } => {
            into_itself(from, to)?;
            match changes::rename(Path::new(from), Path::new(to)) {
                Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                    changes::move_entry(Path::new(from), Path::new(to))
                        .map_err(|e| refused(from, e))
                }
                // The entry in the way is the one named.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(refused(to, e)),
                other => other.map_err(|e| refused(from, e)),
            }
        }
        FsChange::Copy { from, to } => {
            into_itself(from, to)?;
            if std::fs::symlink_metadata(to).is_ok() {
                return Err(refused(
                    to,
                    std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "an entry with that name already exists",
                    ),
                ));
            }
            changes::copy_all(Path::new(from), Path::new(to)).map_err(|e| refused(from, e))
        }
        FsChange::Delete {
            path,
            permanent: false,
        } => {
            // Checked first: a missing entry isn't a machine without a trash.
            std::fs::symlink_metadata(path).map_err(|e| refused(path, e))?;
            changes::move_to_trash(Path::new(path)).map_err(|error| FsRefusal {
                message: format!("{path}: could not move it to the trash: {error}"),
                no_trash: true,
            })
        }
        FsChange::Delete {
            path,
            permanent: true,
        } => {
            let meta = std::fs::symlink_metadata(path).map_err(|e| refused(path, e))?;
            if meta.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            }
            .map_err(|e| refused(path, e))
        }
    }
}

/// Why `from` can't go to `to`: `to` is `from` itself or inside it, where a
/// copy would copy itself forever and a move can't put it.
fn into_itself(from: &str, to: &str) -> Result<(), FsRefusal> {
    if Path::new(to).starts_with(from) {
        return Err(FsRefusal {
            message: format!("{from} can't go into itself ({to})"),
            no_trash: false,
        });
    }
    Ok(())
}

/// Why `path`, whose metadata `meta` is, isn't read: it isn't a regular
/// file.
fn regular(path: &str, meta: &std::fs::Metadata) -> Result<(), String> {
    if meta.is_dir() {
        Err(format!("{path} is a folder, not a file"))
    } else if !meta.is_file() {
        Err(format!("{path} is not a regular file"))
    } else {
        Ok(())
    }
}

/// The first `limit` bytes of `reader`, whose metadata says it is `said`
/// long, its length and whether they aren't all of it. A byte past the
/// limit says whether there is more, whatever the metadata says (a `/proc`
/// file says 0): read whole, it is as long as what was read; cut, at least
/// that long.
fn first_bytes(reader: impl Read, said: u64, limit: u64) -> std::io::Result<(Vec<u8>, u64, bool)> {
    let mut data = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut data)?;
    let read = data.len() as u64;
    let truncated = read > limit;
    data.truncate(limit.try_into().unwrap_or(usize::MAX));
    let len = if truncated { said.max(read) } else { read };
    Ok((data, len, truncated))
}

#[cfg(test)]
mod tests {
    use super::{change, first_bytes, read, write, write_then};
    use pi_rpc::remote::relay::{FsChange, FsStamp};
    use std::fs;

    /// A scratch folder of its own, removed when dropped.
    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("gentle-server-files-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn at(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A save writes the file while it is as it was read, and says how it
    /// is after; a file written since is left as it is and the refusal says
    /// how it is now; a missing file or a folder isn't saved.
    #[test]
    fn a_save_writes_only_what_was_read() {
        let dir = Scratch::new("write");
        fs::write(dir.at("f.txt"), "old").unwrap();
        let stamp = |path: &str| {
            let file = read(path, 0).unwrap();
            FsStamp {
                len: file.len,
                modified: file.modified,
            }
        };
        let read_as = stamp(&dir.at("f.txt"));
        let after = write(&dir.at("f.txt"), b"brand new", read_as).unwrap();
        assert_eq!(fs::read_to_string(dir.at("f.txt")).unwrap(), "brand new");
        assert_eq!(after, stamp(&dir.at("f.txt")));
        assert_eq!(after.len, 9);

        // Written meanwhile (by the agent): the read stamp no longer fits.
        fs::write(dir.at("f.txt"), "the agent's").unwrap();
        let refused = write(&dir.at("f.txt"), b"mine", after).unwrap_err();
        assert_eq!(refused.conflict, Some(stamp(&dir.at("f.txt"))));
        assert_eq!(fs::read_to_string(dir.at("f.txt")).unwrap(), "the agent's");

        // The same length, written later: only its time tells, and it does.
        let read_as = stamp(&dir.at("f.txt"));
        let later = fs::File::options()
            .write(true)
            .open(dir.at("f.txt"))
            .unwrap();
        std::io::Write::write_all(&mut &later, b"THE AGENT'S").unwrap();
        later
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        drop(later);
        let refused = write(&dir.at("f.txt"), b"mine", read_as).unwrap_err();
        assert_eq!(refused.conflict, Some(stamp(&dir.at("f.txt"))));
        assert_eq!(fs::read_to_string(dir.at("f.txt")).unwrap(), "THE AGENT'S");

        // A file larger than a read reads whole is never cut to what was read.
        let huge = FsStamp {
            len: pi_rpc::remote::relay::FS_READ_LIMIT + 1,
            modified: None,
        };
        let refused = write(&dir.at("f.txt"), b"part", huge).unwrap_err();
        assert_eq!(refused.conflict, None, "{}", refused.message);
        assert_eq!(fs::read_to_string(dir.at("f.txt")).unwrap(), "THE AGENT'S");

        fs::create_dir(dir.at("folder")).unwrap();
        for path in [dir.at("missing.txt"), dir.at("folder")] {
            let refused = write(&path, b"x", after).unwrap_err();
            assert_eq!(refused.conflict, None, "{}", refused.message);
        }
        assert!(fs::symlink_metadata(dir.at("missing.txt")).is_err());
    }

    /// Saved through a symlink, the file it points to takes the content and
    /// the link stays a link.
    #[cfg(unix)]
    #[test]
    fn a_save_through_a_link_writes_its_target() {
        let dir = Scratch::new("write-link");
        fs::write(dir.at("real.txt"), "old").unwrap();
        std::os::unix::fs::symlink(dir.at("real.txt"), dir.at("link.txt")).unwrap();
        let file = read(&dir.at("link.txt"), 0).unwrap();
        let read_as = FsStamp {
            len: file.len,
            modified: file.modified,
        };
        write(&dir.at("link.txt"), b"new", read_as).unwrap();
        assert_eq!(fs::read_to_string(dir.at("real.txt")).unwrap(), "new");
        assert!(
            fs::symlink_metadata(dir.at("link.txt"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    /// A symlink pointed elsewhere while its file is saved: the file it led
    /// to, written meanwhile, isn't taken for the one it leads to now, and
    /// neither is replaced.
    #[cfg(unix)]
    #[test]
    fn a_link_moved_during_a_save_replaces_nothing() {
        let dir = Scratch::new("write-link-moved");
        let link = dir.at("link.txt");
        for name in ["one.txt", "two.txt"] {
            fs::write(dir.at(name), "old").unwrap();
        }
        let at = fs::metadata(dir.at("one.txt")).unwrap().modified().unwrap();
        let two = fs::File::options().write(true).open(dir.at("two.txt"));
        two.unwrap().set_modified(at).unwrap();
        std::os::unix::fs::symlink(dir.at("one.txt"), &link).unwrap();
        let file = read(&link, 0).unwrap();
        let read_as = FsStamp {
            len: file.len,
            modified: file.modified,
        };
        let refused = write_then(&link, b"mine", read_as, || {
            fs::write(dir.at("one.txt"), "the agent's").unwrap();
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(dir.at("two.txt"), &link).unwrap();
        })
        .unwrap_err();
        assert_eq!(
            refused.message,
            format!("{link} leads to another file since it was read")
        );
        assert_eq!(refused.conflict, None);
        assert_eq!(
            fs::read_to_string(dir.at("one.txt")).unwrap(),
            "the agent's"
        );
        assert_eq!(fs::read_to_string(dir.at("two.txt")).unwrap(), "old");
        assert_eq!(
            fs::read_dir(&dir.0).unwrap().count(),
            3,
            "nothing left over"
        );
    }

    /// Each change is made as asked; none replaces an existing entry, and a
    /// refused one leaves both entries as they were.
    #[test]
    fn changes_are_made_and_never_replace_an_entry() {
        let dir = Scratch::new("changes");
        change(&FsChange::Create {
            path: dir.at("src/new.rs"),
            is_dir: false,
        })
        .unwrap();
        assert!(fs::metadata(dir.at("src/new.rs")).unwrap().is_file());
        assert!(
            change(&FsChange::Create {
                path: dir.at("src/new.rs"),
                is_dir: false,
            })
            .is_err()
        );
        fs::write(dir.at("a.txt"), "a").unwrap();
        fs::write(dir.at("b.txt"), "b").unwrap();
        let refused = change(&FsChange::Rename {
            from: dir.at("a.txt"),
            to: dir.at("b.txt"),
        })
        .unwrap_err();
        assert!(!refused.no_trash);
        assert!(
            refused.message.starts_with(&dir.at("b.txt")),
            "names the entry in the way: {}",
            refused.message
        );
        assert_eq!(fs::read_to_string(dir.at("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(dir.at("b.txt")).unwrap(), "b");
        assert!(
            change(&FsChange::Copy {
                from: dir.at("a.txt"),
                to: dir.at("b.txt"),
            })
            .is_err()
        );
        assert_eq!(fs::read_to_string(dir.at("b.txt")).unwrap(), "b");
        change(&FsChange::Rename {
            from: dir.at("a.txt"),
            to: dir.at("src/c.txt"),
        })
        .unwrap();
        assert_eq!(fs::read_to_string(dir.at("src/c.txt")).unwrap(), "a");
        change(&FsChange::Copy {
            from: dir.at("src"),
            to: dir.at("src copy"),
        })
        .unwrap();
        assert_eq!(fs::read_to_string(dir.at("src copy/c.txt")).unwrap(), "a");
        change(&FsChange::Delete {
            path: dir.at("src copy"),
            permanent: true,
        })
        .unwrap();
        assert!(fs::symlink_metadata(dir.at("src copy")).is_err());
        // A folder never goes into itself: nothing is copied or moved.
        for into in [
            FsChange::Copy {
                from: dir.at("src"),
                to: dir.at("src/inner"),
            },
            FsChange::Rename {
                from: dir.at("src"),
                to: dir.at("src/inner"),
            },
        ] {
            let refused = change(&into).unwrap_err();
            assert!(
                refused.message.contains("into itself"),
                "{}",
                refused.message
            );
        }
        assert!(fs::symlink_metadata(dir.at("src/inner")).is_err());
        assert_eq!(fs::read_to_string(dir.at("src/c.txt")).unwrap(), "a");
        for gone in [
            FsChange::Delete {
                path: dir.at("missing"),
                permanent: true,
            },
            FsChange::Delete {
                path: dir.at("missing"),
                permanent: false,
            },
            FsChange::Rename {
                from: dir.at("missing"),
                to: dir.at("other"),
            },
        ] {
            let refused = change(&gone).unwrap_err();
            assert!(!refused.no_trash, "{gone:?}: {}", refused.message);
            assert!(refused.message.contains("missing"), "{}", refused.message);
        }
    }

    /// A file whose metadata says it is empty but reads data (`/proc` on
    /// Linux) says how much it read, and that it was cut when the limit cut
    /// it; a regular one reads as its metadata says.
    #[test]
    fn the_length_said_is_what_was_read_when_metadata_says_nothing() {
        let text = b"MemTotal: 1 kB\n";
        let (data, len, cut) = first_bytes(&text[..], 0, 100).unwrap();
        assert_eq!((data.as_slice(), len, cut), (&text[..], 15, false));
        let (data, len, cut) = first_bytes(&text[..], 0, 3).unwrap();
        assert_eq!((data.as_slice(), cut), (&b"Mem"[..], true));
        assert!(len > 3, "at least what was read and more: {len}");
        let (data, len, cut) = first_bytes(&text[..], 15, 3).unwrap();
        assert_eq!((data.as_slice(), len, cut), (&b"Mem"[..], 15, true));
        let (data, len, cut) = first_bytes(&text[..], 15, 0).unwrap();
        assert_eq!((data.len(), len, cut), (0, 15, true));
        let (data, len, cut) = first_bytes(&b""[..], 0, 0).unwrap();
        assert_eq!((data.len(), len, cut), (0, 0, false));
    }
}
