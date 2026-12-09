//! The app's own folder, `<system data dir>/gentle-shell-gpui/`, found the
//! same way by the app (`crates/app/src/shared/data_dir.rs`), the embedded
//! Gentle Shell's home (`<this folder>/shell`) and `gentle-shell-server`,
//! which needs no `dirs` of its own for it.
//!
//! `GENTLE_SHELL_GPUI_DATA_DIR` replaces it (an isolated app); the server an
//! isolated app starts inherits it, so both reach the same folder.

use std::ffi::OsString;
use std::path::PathBuf;

/// The variable that replaces the app's folder.
pub const OVERRIDE: &str = "GENTLE_SHELL_GPUI_DATA_DIR";

/// Whether this process runs as an isolated copy (`GENTLE_SHELL_GPUI_DATA_DIR`).
pub fn overridden() -> bool {
    std::env::var_os(OVERRIDE).is_some_and(|dir| !dir.is_empty())
}

/// The app's folder; `None` when the system has no data directory.
pub fn app() -> Option<PathBuf> {
    app_in(std::env::var_os(OVERRIDE), system_data_dir)
}

/// The app's folder: `over` (`GENTLE_SHELL_GPUI_DATA_DIR`) when not empty,
/// else `<system()>/gentle-shell-gpui`.
pub fn app_in(over: Option<OsString>, system: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    match over {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => system().map(|dir| dir.join("gentle-shell-gpui")),
    }
}

/// The system data folder, as `dirs::data_dir` finds it: the home folder
/// (`HOME` when not empty, else the user database, like `dirs`) joined with
/// `Library/Application Support` on macOS, `$XDG_DATA_HOME` (absolute) or
/// `~/.local/share` elsewhere on Unix, the roaming AppData known folder on
/// Windows.
#[cfg(target_os = "macos")]
pub fn system_data_dir() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join("Library").join("Application Support"))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn system_data_dir() -> Option<PathBuf> {
    xdg_data_dir(std::env::var_os("XDG_DATA_HOME"), std::env::home_dir)
}

/// `$XDG_DATA_HOME` when absolute, else `<home>/.local/share`.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_data_dir(xdg: Option<OsString>, home: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    match xdg.map(PathBuf::from).filter(|dir| dir.is_absolute()) {
        Some(dir) => Some(dir),
        None => home().map(|home| home.join(".local").join("share")),
    }
}

#[cfg(windows)]
pub fn system_data_dir() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    // SAFETY: the returned string is read once and then freed as documented.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None).ok()?;
        let dir = path.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(path.0 as *const _));
        dir
    }
}

#[cfg(not(any(unix, windows)))]
pub fn system_data_dir() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_override_replaces_the_app_folder() {
        let system = || Some(PathBuf::from("/data"));
        let app = PathBuf::from("/data").join("gentle-shell-gpui");
        assert_eq!(app_in(None, system), Some(app.clone()));
        // An empty override is no override.
        assert_eq!(app_in(Some(OsString::new()), system), Some(app));
        // An isolated app (`GENTLE_SHELL_GPUI_DATA_DIR`) has its own, even
        // without a system folder, which is then not looked up.
        assert_eq!(
            app_in(Some("/tmp/iso".into()), || panic!("not looked up")),
            Some(PathBuf::from("/tmp/iso"))
        );
        assert_eq!(app_in(None, || None), None);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn the_linux_data_folder_is_xdg_like_dirs_reads_it() {
        let home = || Some(PathBuf::from("/home/me"));
        assert_eq!(
            xdg_data_dir(None, home),
            Some(PathBuf::from("/home/me/.local/share"))
        );
        assert_eq!(
            xdg_data_dir(Some("/xdg".into()), home),
            Some(PathBuf::from("/xdg"))
        );
        // A relative XDG folder is ignored, as `dirs` does.
        assert_eq!(
            xdg_data_dir(Some("rel".into()), home),
            Some(PathBuf::from("/home/me/.local/share"))
        );
        assert_eq!(xdg_data_dir(None, || None), None);
    }
}
