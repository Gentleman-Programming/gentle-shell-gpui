//! `fs_list` and `fs_read`: a remote tab's Files reads this machine's
//! folders and files for its owner, and only reads them. A folder lists as
//! the app's tree lists its own (`pi_rpc::remote::relay::listing`), and a
//! file reads its first bytes up to the limit asked; nothing here writes,
//! creates, renames or deletes. Blocking I/O: the caller runs each on a
//! thread of its own.

use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use pi_rpc::remote::relay::{FOLDER_LIMIT, FsEntry, FsFile, listing};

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
        modified: meta
            .modified()
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_millis() as u64),
        truncated,
        data,
    })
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
    use super::first_bytes;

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
