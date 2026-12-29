//! The path and name rules behind the tree's context menu, all pure; the
//! changes themselves are `pi_rpc::remote::relay::changes`, shared with the
//! server that changes a remote tab's machine.

use std::path::{Component, Path, PathBuf};

use gentle_core::remote_path;
use gpui_kit::App;

use crate::shared::language;

/// Which computer a tree's paths are on: this one (`Path` rules), or the
/// machine a remote tab follows, whose paths join with `/` whatever this
/// computer uses and where a `\` is part of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disk {
    Here,
    There,
}

impl Disk {
    /// `name` (or a `/`-separated relative path) inside the folder `dir`.
    pub fn join(self, dir: &Path, name: &str) -> PathBuf {
        match self {
            Disk::Here => dir.join(name),
            Disk::There => PathBuf::from(remote_path::join(&dir.to_string_lossy(), name)),
        }
    }

    /// The folder `path` is in.
    pub fn parent(self, path: &Path) -> Option<PathBuf> {
        match self {
            Disk::Here => path.parent().map(Path::to_path_buf),
            Disk::There => remote_path::parent(&path.to_string_lossy()).map(PathBuf::from),
        }
    }

    /// The last name in `path`.
    pub fn file_name(self, path: &Path) -> Option<String> {
        match self {
            Disk::Here => path.file_name().map(|n| n.to_string_lossy().into_owned()),
            Disk::There => remote_path::file_name(&path.to_string_lossy()).map(str::to_string),
        }
    }

    /// Whether `path` is `base` or inside it (a name that only starts like
    /// it is outside).
    pub fn inside(self, path: &Path, base: &Path) -> bool {
        match self {
            Disk::Here => path.starts_with(base),
            Disk::There => {
                remote_path::relative(&path.to_string_lossy(), &base.to_string_lossy()).is_some()
            }
        }
    }
}

/// What a paste does with the clipboard entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipMode {
    Copy,
    Cut,
}

/// The text these messages are made of: they carry a name or a path, and the
/// jobs run off the UI thread, where there is no `&App` to read the interface
/// language from. The tree builds these words before handing the job over.
pub struct Words {
    name_required: String,
    not_valid_name: String,
    cant_paste: String,
    into_itself: String,
    already_exists_in: String,
}

impl Words {
    pub fn read(cx: &App) -> Self {
        Self {
            name_required: language::text(cx, "files.ops.name_required"),
            not_valid_name: language::text(cx, "files.ops.not_valid_name"),
            cant_paste: language::text(cx, "files.ops.cant_paste"),
            into_itself: language::text(cx, "files.ops.into_itself"),
            already_exists_in: language::text(cx, "files.ops.already_exists_in"),
        }
    }
}

/// `path` relative to `root` with `/` separators: `.` for the root itself,
/// the full path for anything outside it.
pub fn relative_path(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => path.display().to_string(),
    }
}

/// The folder a paste on `target` lands in: the folder itself, or a file's
/// parent. A folder pasted onto itself lands beside itself.
pub fn paste_dir(disk: Disk, target: &Path, target_is_dir: bool, source: &Path) -> PathBuf {
    if target_is_dir && target != source {
        target.to_path_buf()
    } else {
        disk.parent(target).unwrap_or_else(|| target.to_path_buf())
    }
}

/// `name copy.ext`, then `name copy 2.ext`, … beside `path`: the first name
/// `exists` reports free. Folders and dotfiles (`.env`) keep their whole name
/// as the stem.
pub fn copy_name(disk: Disk, path: &Path, is_dir: bool, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let parent = disk.parent(path).unwrap_or_default();
    let name = disk.file_name(path).unwrap_or_default();
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if !is_dir && dot > 0 => name.split_at(dot),
        _ => (name.as_str(), ""),
    };
    (1u32..)
        .map(|n| match n {
            1 => disk.join(&parent, &format!("{stem} copy{ext}")),
            n => disk.join(&parent, &format!("{stem} copy {n}{ext}")),
        })
        .find(|candidate| !exists(candidate))
        .expect("an unused copy name")
}

/// Where pasting `source` into `dir` puts it. A copy never overwrites: a
/// taken name (pasting beside the original included) gets a ` copy` suffix.
/// A move refuses a taken name and a folder moving into itself; moving to
/// where it already is gives `Ok(None)`.
pub fn paste_destination(
    disk: Disk,
    source: &Path,
    source_is_dir: bool,
    dir: &Path,
    mode: ClipMode,
    words: &Words,
    exists: impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, String> {
    let shown = disk
        .file_name(source)
        .ok_or_else(|| format!("{} {}", words.cant_paste, source.display()))?;
    let dest = match (disk, source.file_name()) {
        // `shown` is lossy: a name here may not be UTF-8.
        (Disk::Here, Some(name)) => dir.join(name),
        _ => disk.join(dir, &shown),
    };
    if source_is_dir && disk.inside(dir, source) {
        return Err(format!(
            "{} “{shown}” {}",
            words.cant_paste, words.into_itself
        ));
    }
    match mode {
        ClipMode::Cut if dest == source => Ok(None),
        ClipMode::Cut if exists(&dest) => Err(format!(
            "“{shown}” {} {}",
            words.already_exists_in,
            disk.file_name(dir)
                .unwrap_or_else(|| dir.display().to_string())
        )),
        ClipMode::Cut => Ok(Some(dest)),
        ClipMode::Copy if exists(&dest) => Ok(Some(copy_name(disk, &dest, source_is_dir, exists))),
        ClipMode::Copy => Ok(Some(dest)),
    }
}

/// `name` as a new single entry beside others: not empty, not `.`/`..`, no
/// separators (on another machine only `/` is one).
pub fn check_name<'a>(disk: Disk, name: &'a str, words: &Words) -> Result<&'a str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(words.name_required.clone());
    }
    let separator = disk == Disk::Here && name.contains(std::path::MAIN_SEPARATOR);
    if name == "." || name == ".." || name.contains('/') || separator {
        return Err(format!("“{name}” {}", words.not_valid_name));
    }
    Ok(name)
}

/// A new entry typed into `dir`: `a/b/c.rs` creates the folders on the way.
pub fn new_entry_path(
    disk: Disk,
    dir: &Path,
    typed: &str,
    words: &Words,
) -> Result<PathBuf, String> {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() {
        return Err(words.name_required.clone());
    }
    let invalid = || format!("“{typed}” {}", words.not_valid_name);
    match disk {
        Disk::Here => {
            let rel = Path::new(typed);
            if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
                return Err(invalid());
            }
            Ok(dir.join(rel))
        }
        Disk::There => {
            if typed.starts_with('/') {
                return Err(invalid());
            }
            let names: Vec<&str> = typed.split('/').filter(|n| !n.is_empty()).collect();
            if names.iter().any(|n| *n == "." || *n == "..") {
                return Err(invalid());
            }
            Ok(disk.join(dir, &names.join("/")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn taken(paths: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<PathBuf> = paths.iter().map(PathBuf::from).collect();
        move |p| set.contains(p)
    }

    /// The words in English, as the catalog gives them.
    fn words() -> Words {
        Words {
            name_required: "A name is required".into(),
            not_valid_name: "is not a valid name".into(),
            cant_paste: "Can't paste".into(),
            into_itself: "into itself".into(),
            already_exists_in: "already exists in".into(),
        }
    }

    #[test]
    fn messages_carry_the_name_or_path_they_are_about() {
        let words = words();
        assert_eq!(
            check_name(Disk::Here, "a/b", &words).unwrap_err(),
            "“a/b” is not a valid name"
        );
        assert_eq!(
            check_name(Disk::Here, "  ", &words).unwrap_err(),
            "A name is required"
        );
        assert_eq!(
            new_entry_path(Disk::Here, Path::new("/r"), " ", &words).unwrap_err(),
            "A name is required"
        );
        assert_eq!(
            paste_destination(
                Disk::Here,
                Path::new("/r/src"),
                true,
                Path::new("/r/src/deep"),
                ClipMode::Copy,
                &words,
                taken(&[])
            )
            .unwrap_err(),
            "Can't paste “src” into itself"
        );
        assert_eq!(
            paste_destination(
                Disk::Here,
                Path::new("/r/a.rs"),
                false,
                Path::new("/r/src"),
                ClipMode::Cut,
                &words,
                taken(&["/r/src/a.rs"])
            )
            .unwrap_err(),
            "“a.rs” already exists in src"
        );
    }

    /// Another machine's paths join and split on `/` only, whatever this
    /// computer uses: a `\` there is part of a name.
    #[test]
    fn paths_there_join_with_slashes_and_keep_backslashes_in_names() {
        let there = Disk::There;
        let words = words();
        let none = taken(&[]);
        assert_eq!(
            copy_name(there, Path::new(r"/p/a\b.rs"), false, &none),
            PathBuf::from(r"/p/a\b copy.rs")
        );
        assert_eq!(
            new_entry_path(there, Path::new("/r"), "a//b.rs/", &words),
            Ok(PathBuf::from("/r/a/b.rs"))
        );
        assert!(new_entry_path(there, Path::new("/r"), "a/../x", &words).is_err());
        assert!(new_entry_path(there, Path::new("/r"), "/etc/x", &words).is_err());
        assert_eq!(check_name(there, r"a\b", &words), Ok(r"a\b"));
        assert!(check_name(there, "a/b", &words).is_err());
        assert_eq!(
            paste_dir(there, Path::new("/r/src/a.rs"), false, Path::new("/x")),
            PathBuf::from("/r/src")
        );
        assert_eq!(
            paste_destination(
                there,
                Path::new("/r/a.rs"),
                false,
                Path::new("/r"),
                ClipMode::Copy,
                &words,
                taken(&["/r/a.rs"])
            ),
            Ok(Some(PathBuf::from("/r/a copy.rs")))
        );
        assert!(
            paste_destination(
                there,
                Path::new("/r/src"),
                true,
                Path::new("/r/src/deep"),
                ClipMode::Cut,
                &words,
                &none
            )
            .is_err()
        );
        assert!(there.inside(Path::new("/r/src/x"), Path::new("/r/src")));
        assert!(!there.inside(Path::new("/r/srcs"), Path::new("/r/src")));
    }

    #[test]
    fn copy_names_count_up_past_taken_ones() {
        let none = taken(&[]);
        assert_eq!(
            copy_name(Disk::Here, Path::new("/p/main.rs"), false, &none),
            PathBuf::from("/p/main copy.rs")
        );
        assert_eq!(
            copy_name(Disk::Here, Path::new("/p/a.tar.gz"), false, &none),
            PathBuf::from("/p/a.tar copy.gz")
        );
        assert_eq!(
            copy_name(Disk::Here, Path::new("/p/.env"), false, &none),
            PathBuf::from("/p/.env copy")
        );
        assert_eq!(
            copy_name(Disk::Here, Path::new("/p/v1.2"), true, &none),
            PathBuf::from("/p/v1.2 copy")
        );
        let some = taken(&["/p/main copy.rs", "/p/main copy 2.rs"]);
        assert_eq!(
            copy_name(Disk::Here, Path::new("/p/main.rs"), false, some),
            PathBuf::from("/p/main copy 3.rs")
        );
    }

    #[test]
    fn relative_paths_use_slashes_and_fall_back_to_absolute() {
        let root = Path::new("/repo");
        assert_eq!(relative_path(root, Path::new("/repo")), ".");
        assert_eq!(
            relative_path(root, Path::new("/repo/src/main.rs")),
            "src/main.rs"
        );
        assert_eq!(
            relative_path(root, Path::new("/elsewhere/x")),
            "/elsewhere/x"
        );
        // A sibling sharing the prefix is not inside.
        assert_eq!(
            relative_path(root, Path::new("/repository/x")),
            "/repository/x"
        );
    }

    #[test]
    fn pastes_land_in_the_folder_or_the_files_parent() {
        let elsewhere = Path::new("/x/y");
        assert_eq!(
            paste_dir(Disk::Here, Path::new("/r/src"), true, elsewhere),
            PathBuf::from("/r/src")
        );
        assert_eq!(
            paste_dir(Disk::Here, Path::new("/r/src/a.rs"), false, elsewhere),
            PathBuf::from("/r/src")
        );
        assert_eq!(
            paste_dir(Disk::Here, Path::new("/r/src"), true, Path::new("/r/src")),
            PathBuf::from("/r")
        );

        let free = taken(&[]);
        assert_eq!(
            paste_destination(
                Disk::Here,
                Path::new("/r/a.rs"),
                false,
                Path::new("/r/src"),
                ClipMode::Cut,
                &words(),
                &free
            ),
            Ok(Some(PathBuf::from("/r/src/a.rs")))
        );
        // Moving onto itself does nothing; copying beside itself makes a copy.
        let original = taken(&["/r/a.rs"]);
        assert_eq!(
            paste_destination(
                Disk::Here,
                Path::new("/r/a.rs"),
                false,
                Path::new("/r"),
                ClipMode::Cut,
                &words(),
                &original
            ),
            Ok(None)
        );
        assert_eq!(
            paste_destination(
                Disk::Here,
                Path::new("/r/a.rs"),
                false,
                Path::new("/r"),
                ClipMode::Copy,
                &words(),
                &original
            ),
            Ok(Some(PathBuf::from("/r/a copy.rs")))
        );
        // A move never replaces an entry.
        let clash = taken(&["/r/src/a.rs"]);
        assert!(
            paste_destination(
                Disk::Here,
                Path::new("/r/a.rs"),
                false,
                Path::new("/r/src"),
                ClipMode::Cut,
                &words(),
                clash
            )
            .is_err()
        );
    }

    /// A name that isn't UTF-8 is only shown lossily: pasted where it is,
    /// it stays, and elsewhere it keeps its own bytes.
    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_pasted_as_it_is() {
        use std::os::unix::ffi::OsStrExt as _;
        let name = std::ffi::OsStr::from_bytes(b"bad\xff.txt");
        let source = Path::new("/r/src").join(name);
        let paste = |dir: &str, mode| {
            paste_destination(
                Disk::Here,
                &source,
                false,
                Path::new(dir),
                mode,
                &words(),
                taken(&[]),
            )
        };
        assert_eq!(paste("/r/src", ClipMode::Cut), Ok(None));
        for mode in [ClipMode::Cut, ClipMode::Copy] {
            assert_eq!(
                paste("/r/docs", mode),
                Ok(Some(Path::new("/r/docs").join(name)))
            );
        }
    }

    #[test]
    fn folders_cannot_be_pasted_into_their_own_subtree() {
        let free = taken(&[]);
        for mode in [ClipMode::Cut, ClipMode::Copy] {
            assert!(
                paste_destination(
                    Disk::Here,
                    Path::new("/r/src"),
                    true,
                    Path::new("/r/src/deep"),
                    mode,
                    &words(),
                    &free
                )
                .is_err()
            );
            assert!(
                paste_destination(
                    Disk::Here,
                    Path::new("/r/src"),
                    true,
                    Path::new("/r/src"),
                    mode,
                    &words(),
                    &free
                )
                .is_err()
            );
        }
        // `/r/srcs` only shares a prefix.
        assert_eq!(
            paste_destination(
                Disk::Here,
                Path::new("/r/src"),
                true,
                Path::new("/r/srcs"),
                ClipMode::Cut,
                &words(),
                &free
            ),
            Ok(Some(PathBuf::from("/r/srcs/src")))
        );
    }

    #[test]
    fn names_are_single_entries_and_new_paths_stay_inside() {
        let words = words();
        assert_eq!(check_name(Disk::Here, "  lib.rs ", &words), Ok("lib.rs"));
        assert!(check_name(Disk::Here, "", &words).is_err());
        assert!(check_name(Disk::Here, "..", &words).is_err());
        assert!(check_name(Disk::Here, "a/b", &words).is_err());
        assert_eq!(
            new_entry_path(Disk::Here, Path::new("/r"), "a/b.rs", &words),
            Ok(PathBuf::from("/r/a/b.rs"))
        );
        assert_eq!(
            new_entry_path(Disk::Here, Path::new("/r"), "dir/", &words),
            Ok(PathBuf::from("/r/dir"))
        );
        assert!(new_entry_path(Disk::Here, Path::new("/r"), "../x", &words).is_err());
        assert!(new_entry_path(Disk::Here, Path::new("/r"), "/etc/x", &words).is_err());
    }
}
