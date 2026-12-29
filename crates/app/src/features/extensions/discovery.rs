//! Finding packages in `<app data>/user-extensions/` (ADR 0005, Trust
//! model): one folder per package, named after its id, with
//! `extension.json` and `main.js`. A folder that can't be a package is
//! listed with its problems, never skipped silently and never a crash. Every
//! read is capped, nothing follows a symbolic link, and the digest that
//! binds the person's consent covers the bytes that were read.
//!
//! Runs off the UI thread: a scan reads up to [`PACKAGES_MAX`] packages.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use gentle_core::extensions::manifest::{MAIN, MAIN_MAX_BYTES, MANIFEST_MAX_BYTES, PACKAGES_MAX};
use gentle_core::extensions::{Manifest, validate_folder};
use sha2::{Digest as _, Sha256};

const MANIFEST: &str = "extension.json";
/// The most bytes of `extension.json` and `.js` files one digest reads.
pub const DIGEST_MAX_BYTES: usize = 4 * 1024 * 1024;
/// The most files and folders one digest walks through.
const DIGEST_MAX_ENTRIES: usize = 10_000;

/// A package folder as found.
pub struct Found {
    /// The folder's name, which must be the id.
    pub folder: String,
    pub path: PathBuf,
    pub outcome: Result<Loaded, Vec<String>>,
}

/// A package that can run: what was read and its digest.
pub struct Loaded {
    pub manifest: Manifest,
    pub code: String,
    /// SHA-256, in hex, of `extension.json` and every `.js` file.
    pub digest: String,
}

/// Every package folder in `dir` (created when missing), by folder name; at
/// most [`PACKAGES_MAX`]. Names starting with `.` and plain files are not
/// packages.
pub fn scan(dir: &Path) -> Vec<Found> {
    if let Err(err) = std::fs::create_dir_all(dir) {
        eprintln!(
            "gentle-shell-gpui: could not create {}: {err}",
            dir.display()
        );
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(String, PathBuf, bool)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            (!name.starts_with('.') && (kind.is_dir() || kind.is_symlink()))
                .then(|| (name, entry.path(), kind.is_symlink()))
        })
        .take(PACKAGES_MAX)
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates
        .into_iter()
        .map(|(folder, path, link)| {
            let outcome = if link {
                Err(vec!["the package folder is a symbolic link".to_string()])
            } else {
                load(&folder, &path)
            };
            Found {
                folder,
                path,
                outcome,
            }
        })
        .collect()
}

/// The package in `dir`'s folder `folder`, as [`scan`] would find it; `None`
/// when there is no such folder.
pub fn scan_one(dir: &Path, folder: &str) -> Option<Found> {
    let path = dir.join(folder);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    let outcome = if meta.file_type().is_symlink() {
        Err(vec!["the package folder is a symbolic link".to_string()])
    } else if meta.is_dir() {
        load(folder, &path)
    } else {
        return None;
    };
    Some(Found {
        folder: folder.to_string(),
        path,
        outcome,
    })
}

/// Reads and checks one package folder, with every problem at once.
fn load(folder: &str, path: &Path) -> Result<Loaded, Vec<String>> {
    let mut problems = Vec::new();
    let manifest_bytes = read_capped(&path.join(MANIFEST), MANIFEST, MANIFEST_MAX_BYTES)
        .map_err(|p| problems.push(p))
        .ok();
    let main_bytes = read_capped(&path.join(MAIN), MAIN, MAIN_MAX_BYTES)
        .map_err(|p| problems.push(p))
        .ok();
    let manifest = manifest_bytes.as_ref().and_then(|bytes| {
        let Ok(text) = std::str::from_utf8(bytes) else {
            problems.push(format!("{MANIFEST} is not UTF-8 text"));
            return None;
        };
        match Manifest::parse(text) {
            Ok(manifest) => Some(manifest),
            Err(errors) => {
                problems.extend(errors);
                None
            }
        }
    });
    if let Some(manifest) = &manifest
        && let Err(problem) = validate_folder(folder, manifest)
    {
        problems.push(problem);
    }
    let code = main_bytes.as_ref().and_then(|bytes| {
        String::from_utf8(bytes.clone())
            .map_err(|_| problems.push(format!("{MAIN} is not UTF-8 text")))
            .ok()
    });
    let (Some(manifest), Some(code), Some(manifest_bytes), Some(main_bytes)) =
        (manifest, code, manifest_bytes, main_bytes)
    else {
        return Err(problems);
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    let digest = digest(path, &manifest_bytes, &main_bytes).map_err(|p| vec![p])?;
    Ok(Loaded {
        manifest,
        code,
        digest,
    })
}

/// A package file: not a link, at most `max` bytes (at most `max + 1` are
/// read to know). The problem names the file.
fn read_capped(path: &Path, name: &str, max: usize) -> Result<Vec<u8>, String> {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("{name} is missing"));
        }
        Err(err) => return Err(format!("{name} could not be read: {err}")),
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("{name} is a symbolic link"));
        }
        Ok(meta) if !meta.is_file() => return Err(format!("{name} is not a file")),
        Ok(_) => {}
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(max as u64 + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("{name} could not be read: {err}"))?;
    if bytes.len() > max {
        return Err(too_large(name, max));
    }
    Ok(bytes)
}

fn too_large(name: &str, max: usize) -> String {
    if max >= 1024 * 1024 {
        format!("{name} is larger than {} MiB", max / (1024 * 1024))
    } else {
        format!("{name} is larger than {} KiB", max / 1024)
    }
}

/// SHA-256 of the package's `extension.json` and every `.js` file under it
/// (links are not followed), by relative path with `/`: for each, the path,
/// a zero byte, its length (8 bytes, little endian) and its bytes. The two
/// files already read are hashed as read, so the digest covers the code
/// that runs. At most [`DIGEST_MAX_BYTES`] in all.
///
/// An error unless the folder lists both files under their exact names:
/// a file system that ignores case also opens `main.JS` as `main.js`, and
/// that code would run without being covered.
pub fn digest(root: &Path, manifest: &[u8], main: &[u8]) -> Result<String, String> {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut entries = 0;
    while let Some((dir, prefix)) = stack.pop() {
        let read = std::fs::read_dir(&dir)
            .map_err(|err| format!("{} could not be read: {err}", dir.display()))?;
        for entry in read.filter_map(Result::ok) {
            entries += 1;
            if entries > DIGEST_MAX_ENTRIES {
                return Err(format!(
                    "the package has more than {DIGEST_MAX_ENTRIES} files and folders"
                ));
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            if kind.is_dir() {
                stack.push((entry.path(), format!("{relative}/")));
            } else if kind.is_file() && (relative == MANIFEST || name.ends_with(".js")) {
                files.push((relative, entry.path()));
            }
        }
    }
    for name in [MANIFEST, MAIN] {
        if !files.iter().any(|(relative, _)| relative == name) {
            return Err(format!(
                "{name} must be in the package's folder, named exactly \"{name}\""
            ));
        }
    }
    files.sort();
    let mut hasher = Sha256::new();
    let mut total = 0usize;
    for (relative, path) in files {
        let bytes = match relative.as_str() {
            MANIFEST => manifest.to_vec(),
            MAIN => main.to_vec(),
            _ => read_capped(
                &path,
                &relative,
                DIGEST_MAX_BYTES - total.min(DIGEST_MAX_BYTES),
            )
            .map_err(|_| total_too_large())?,
        };
        total += bytes.len();
        if total > DIGEST_MAX_BYTES {
            return Err(total_too_large());
        }
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn total_too_large() -> String {
    format!(
        "extension.json and the .js files are larger than {} MiB in all",
        DIGEST_MAX_BYTES / (1024 * 1024)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::extensions::runtime::tests::Scratch;

    const HELLO: &str = r#"{ "api": 0, "id": "hello", "name": "Hello", "version": "1.0.0" }"#;

    fn package(root: &Path, folder: &str, manifest: &str, main: &str) -> PathBuf {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST), manifest).unwrap();
        std::fs::write(dir.join(MAIN), main).unwrap();
        dir
    }

    fn problems(found: &[Found], folder: &str) -> Vec<String> {
        match &found.iter().find(|f| f.folder == folder).unwrap().outcome {
            Err(problems) => problems.clone(),
            Ok(_) => panic!("{folder} was accepted"),
        }
    }

    #[test]
    fn bad_packages_are_listed_with_their_problems() {
        let scratch = Scratch::new("discovery");
        let root = scratch.path().join("user-extensions");
        package(&root, "hello", HELLO, "gentle.log('hi');");
        package(&root, "Hello2", HELLO, "");
        package(&root, "broken", "{ \"api\": 0 }", "");
        let big = package(&root, "big", &HELLO.replace("hello", "big"), "");
        std::fs::write(big.join(MAIN), vec![b' '; MAIN_MAX_BYTES + 1]).unwrap();
        let missing = root.join("missing");
        std::fs::create_dir_all(&missing).unwrap();
        std::fs::write(root.join("notes.txt"), "not a package").unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        #[cfg(unix)]
        {
            let elsewhere = package(
                scratch.path(),
                "linked",
                &HELLO.replace("hello", "linked"),
                "",
            );
            std::os::unix::fs::symlink(&elsewhere, root.join("linked")).unwrap();
            let inner = package(&root, "inner", &HELLO.replace("hello", "inner"), "");
            std::fs::remove_file(inner.join(MAIN)).unwrap();
            std::os::unix::fs::symlink(elsewhere.join(MAIN), inner.join(MAIN)).unwrap();
        }

        let found = scan(&root);
        let folders: Vec<&str> = found.iter().map(|f| f.folder.as_str()).collect();
        #[cfg(unix)]
        assert_eq!(
            folders,
            [
                "Hello2", "big", "broken", "hello", "inner", "linked", "missing"
            ]
        );
        #[cfg(not(unix))]
        assert_eq!(folders, ["Hello2", "big", "broken", "hello", "missing"]);

        let hello = found.iter().find(|f| f.folder == "hello").unwrap();
        let loaded = hello.outcome.as_ref().ok().unwrap();
        assert_eq!(loaded.manifest.id, "hello");
        assert_eq!(loaded.code, "gentle.log('hi');");
        assert_eq!(loaded.digest.len(), 64);
        assert_eq!(
            problems(&found, "Hello2"),
            ["the folder \"Hello2\" must be named after the extension id \"hello\""]
        );
        assert_eq!(problems(&found, "big"), ["main.js is larger than 1 MiB"]);
        let broken = problems(&found, "broken");
        assert!(broken.contains(&"id: missing".to_string()), "{broken:?}");
        assert!(broken.contains(&"name: missing".to_string()), "{broken:?}");
        assert_eq!(
            problems(&found, "missing"),
            ["extension.json is missing", "main.js is missing"]
        );
        #[cfg(unix)]
        {
            assert_eq!(
                problems(&found, "linked"),
                ["the package folder is a symbolic link"]
            );
            assert_eq!(problems(&found, "inner"), ["main.js is a symbolic link"]);
        }
    }

    #[test]
    fn the_digest_covers_the_manifest_and_every_js_file() {
        let scratch = Scratch::new("digest");
        let root = scratch.path().join("user-extensions");
        let dir = package(&root, "hello", HELLO, "1");
        let digest = || match scan_one(&root, "hello").unwrap().outcome {
            Ok(loaded) => loaded.digest,
            Err(problems) => panic!("{problems:?}"),
        };
        let first = digest();
        assert_eq!(digest(), first, "the same content, the same digest");
        std::fs::write(dir.join("README.md"), "docs are not code").unwrap();
        assert_eq!(digest(), first);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("lib/util.js"), "2").unwrap();
        let with_lib = digest();
        assert_ne!(with_lib, first, "a new .js file");
        std::fs::write(dir.join("lib/util.js"), "3").unwrap();
        assert_ne!(digest(), with_lib, "a changed .js file");
        std::fs::write(dir.join(MAIN), "4").unwrap();
        let main_changed = digest();
        std::fs::write(dir.join(MANIFEST), HELLO.replace("1.0.0", "1.0.1")).unwrap();
        assert_ne!(digest(), main_changed, "a changed manifest");

        std::fs::write(dir.join("lib/big.js"), vec![b' '; DIGEST_MAX_BYTES]).unwrap();
        match scan_one(&root, "hello").unwrap().outcome {
            Err(problems) => assert_eq!(
                problems,
                ["extension.json and the .js files are larger than 4 MiB in all"]
            ),
            Ok(_) => panic!("over the digest's limit"),
        }
        assert!(scan_one(&root, "nothing").is_none());
    }

    /// A file system that ignores case opens `main.JS` as `main.js`, which
    /// would run code the digest doesn't cover: the exact names are required
    /// (one that doesn't ignore it finds the file missing).
    #[test]
    fn files_spelled_differently_are_rejected() {
        let scratch = Scratch::new("discovery-case");
        let root = scratch.path().join("user-extensions");
        for (folder, name, spelled) in [
            ("main", MAIN, "main.JS"),
            ("manifest", MANIFEST, "Extension.json"),
        ] {
            let dir = package(&root, folder, &HELLO.replace("hello", folder), "");
            std::fs::rename(dir.join(name), dir.join(spelled)).unwrap();
            let problem = if dir.join(name).exists() {
                format!("{name} must be in the package's folder, named exactly \"{name}\"")
            } else {
                format!("{name} is missing")
            };
            assert_eq!(problems(&scan(&root), folder), [problem]);
        }
    }
}
