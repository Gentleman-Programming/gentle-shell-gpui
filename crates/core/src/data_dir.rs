//! The app's own folder: `<data dir>/gentle-shell-gpui/` (workspaces,
//! settings, the single-instance record, the toolchain it installs) — one
//! rule for every consumer of it: the app (`crates/app/src/shared/
//! data_dir.rs`) and the headless server, which reads the host's theme
//! choice. `GENTLE_SHELL_GPUI_DATA_DIR` replaces the folder: a build
//! started with it is a separate app next to the installed one, while
//! Gentle Shell, its homes and sign-ins stay the real ones
//! (docs/development.md, Isolated testing).
//!
//! The rule is pure ([`resolve`]): the environment and the system's data
//! folder are read at the edges and passed in.

use std::ffi::OsStr;
use std::path::PathBuf;

/// The environment variable that replaces the app's folder.
pub const OVERRIDE: &str = "GENTLE_SHELL_GPUI_DATA_DIR";

/// The folder's name inside the system's data folder.
pub const FOLDER: &str = "gentle-shell-gpui";

/// Whether `value` is an override: set and non-empty (whitespace counts,
/// only the empty string counts as unset). The one spelling of the rule,
/// so [`resolve`] and the app's `overridden()` agree on it.
pub fn is_override(value: Option<&OsStr>) -> bool {
    value.is_some_and(|dir| !dir.is_empty())
}

/// The app's folder: a non-empty `override_value` wins, else the system
/// data folder joined with [`FOLDER`]; `None` when there is neither.
pub fn resolve(
    override_value: Option<&OsStr>,
    system_data_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if is_override(override_value) {
        override_value.map(PathBuf::from)
    } else {
        system_data_dir.map(|dir| dir.join(FOLDER))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_non_empty_override_wins() {
        assert_eq!(
            resolve(
                Some(OsStr::new("/tmp/isolated")),
                Some(PathBuf::from("/data"))
            ),
            Some(PathBuf::from("/tmp/isolated"))
        );
    }

    #[test]
    fn an_empty_override_is_ignored() {
        assert_eq!(
            resolve(Some(OsStr::new("")), Some(PathBuf::from("/data"))),
            Some(PathBuf::from("/data").join(FOLDER))
        );
        assert_eq!(resolve(Some(OsStr::new("")), None), None);
    }

    #[test]
    fn the_system_dir_gets_the_folder_joined() {
        assert_eq!(
            resolve(None, Some(PathBuf::from("/data"))),
            Some(PathBuf::from("/data").join(FOLDER))
        );
    }

    #[test]
    fn neither_leaves_no_folder() {
        assert_eq!(resolve(None, None), None);
    }

    #[test]
    fn a_whitespace_override_still_wins() {
        // resolve and is_override agree on the boundary: whitespace is set.
        assert_eq!(
            resolve(Some(OsStr::new(" ")), Some(PathBuf::from("/data"))),
            Some(PathBuf::from(" "))
        );
    }

    #[test]
    fn the_override_predicate_is_set_and_non_empty() {
        assert!(is_override(Some(OsStr::new("/tmp/isolated"))));
        // Whitespace is still an override: only the empty string is not set.
        assert!(is_override(Some(OsStr::new(" "))));
        assert!(!is_override(Some(OsStr::new(""))));
        assert!(!is_override(None));
    }
}
