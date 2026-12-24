//! Tar downloads unpacked without symbolic links. Windows can't create one
//! without Developer Mode, and the Linux Java runtime a WSL backend needs
//! links its license files (`legal/<module>/LICENSE -> ../java.base/LICENSE`),
//! so there each link is written as a copy of the file it points to, once
//! the rest of the archive is out. A link pointing outside the archive or
//! to nothing is skipped with a log line. macOS and Linux keep `tar`'s own
//! unpack (see `fetch::extract`).

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use gentle_core::archive_links::{inside_root, resolve_link};

use super::{Log, Words};

/// Unpack a `.tar.gz` or `.tar.xz` into `dest`, links as copies.
pub(super) fn extract_tar_copying_links(
    archive: &Path,
    dest: &Path,
    log: &Log,
    words: &Words,
) -> io::Result<()> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    let skipped = words.error_unpack_link_skipped.as_str();
    if name.ends_with(".tar.xz") {
        let mut tar = Vec::new();
        lzma_rs::xz_decompress(&mut io::BufReader::new(fs::File::open(archive)?), &mut tar)
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} {e}", words.extraction.not_xz),
                )
            })?;
        unpack_copying_links(tar::Archive::new(io::Cursor::new(tar)), dest, skipped, log)
    } else {
        let gz = flate2::read::GzDecoder::new(fs::File::open(archive)?);
        unpack_copying_links(tar::Archive::new(gz), dest, skipped, log)
    }
}

/// Unpack every entry but the symbolic links as `tar` does (it refuses an
/// entry escaping `dest`), then write each link as a copy of its target.
fn unpack_copying_links<R: Read>(
    mut archive: tar::Archive<R>,
    dest: &Path,
    skipped: &str,
    log: &Log,
) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_symlink() {
            let link = entry.path()?.into_owned();
            let target = entry
                .link_name()?
                .map(|t| t.into_owned())
                .unwrap_or_default();
            links.push((link, target));
        } else {
            entry.unpack_in(dest)?;
        }
    }
    // A link may point to another link: copy in passes until one lands nothing.
    loop {
        let count = links.len();
        let mut left = Vec::with_capacity(count);
        for (link, target) in links {
            if !copy_link(dest, &link, &target)? {
                left.push((link, target));
            }
        }
        links = left;
        if links.is_empty() || links.len() == count {
            break;
        }
    }
    for (link, target) in links {
        log(format!(
            "  {skipped} {} -> {}",
            link.display(),
            target.display()
        ));
    }
    Ok(())
}

/// Copy the file `link` points to into its place; `false` when the target
/// leaves `dest`, isn't there (yet) or isn't a file.
fn copy_link(dest: &Path, link: &Path, target: &Path) -> io::Result<bool> {
    let Some(source) = resolve_link(link, target) else {
        return Ok(false);
    };
    let source = dest.join(source);
    if !fs::symlink_metadata(&source).is_ok_and(|meta| meta.is_file()) {
        return Ok(false);
    }
    // `resolve_link` accepted the link's own path, so it stays inside too.
    let Some(at) = inside_root(link) else {
        return Ok(false);
    };
    let at = dest.join(at);
    if let Some(parent) = at.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&source, &at)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn tar_with(entries: &[(&str, Result<&str, &str>)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, entry) in entries {
            let mut header = tar::Header::new_gnu();
            match entry {
                Ok(data) => {
                    header.set_size(data.len() as u64);
                    header.set_mode(0o644);
                    tar.append_data(&mut header, path, data.as_bytes()).unwrap();
                }
                Err(target) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_size(0);
                    header.set_mode(0o777);
                    header.set_link_name(target).unwrap();
                    tar.append_data(&mut header, path, io::empty()).unwrap();
                }
            }
        }
        tar.into_inner().unwrap()
    }

    /// The JRE's license links become copies, wherever the archive lists
    /// them; links escaping the archive or pointing at nothing are skipped
    /// and logged, never followed.
    #[test]
    fn links_unpack_as_copies_of_their_targets_inside_the_archive() {
        let dir = std::env::temp_dir().join(format!("gs-setup-archive-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("outside"), "secret").unwrap();
        let tar = tar_with(&[
            // Listed before its target, and a link to that link.
            ("jre/legal/jdk.zipfs/LICENSE", Err("../java.base/LICENSE")),
            ("jre/legal/jdk.net/LICENSE", Err("../jdk.zipfs/LICENSE")),
            ("jre/legal/java.base/LICENSE", Ok("GPLv2")),
            ("jre/evil", Err("../../outside")),
            ("jre/dangling", Err("nothing")),
        ]);
        let lines = Mutex::new(Vec::new());
        let log = |line: String| lines.lock().unwrap().push(line);
        let out = dir.join("unpacked");
        unpack_copying_links(tar::Archive::new(&tar[..]), &out, "Skipped", &log).unwrap();

        for copy in ["jre/legal/jdk.zipfs/LICENSE", "jre/legal/jdk.net/LICENSE"] {
            let path = out.join(copy);
            assert!(fs::symlink_metadata(&path).unwrap().is_file(), "{copy}");
            assert_eq!(fs::read_to_string(&path).unwrap(), "GPLv2");
        }
        assert!(fs::symlink_metadata(out.join("jre/evil")).is_err());
        assert!(fs::symlink_metadata(out.join("jre/dangling")).is_err());
        let lines = lines.into_inner().unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|line| line.starts_with("  Skipped jre")));
        fs::remove_dir_all(&dir).unwrap();
    }
}
