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

/// The app's folder; `None` when the system has no data directory. A
/// relative override counts from the folder the process started in
/// ([`start_dir`]), so its homes and launchers are absolute.
pub fn app() -> Option<PathBuf> {
    app_from(std::env::var_os(OVERRIDE), start_dir, system_data_dir)
}

/// [`app_in`], a relative override joined to `started()`: `None` when
/// there is no start folder (the process started in one since removed) or
/// the result is still relative (a drive-relative `C:dir` on Windows), never
/// a relative folder that later moves with the current one.
fn app_from(
    over: Option<OsString>,
    started: impl FnOnce() -> Option<PathBuf>,
    system: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let app = app_in(over, system)?;
    if app.is_absolute() {
        return Some(app);
    }
    Some(started()?.join(&app)).filter(|dir| dir.is_absolute())
}

/// The folder this process was in the first time it looked for the app's
/// folder (early at start, before Windows moves the app to a neutral one),
/// never a later current folder.
fn start_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| std::env::current_dir().ok()).clone()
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
        use std::os::windows::ffi::OsStringExt as _;
        let path = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None).ok()?;
        // Its UTF-16 as is (like `dirs`), even what isn't valid Unicode.
        let dir = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0 as *const _));
        Some(dir)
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

    /// CR 868: a relative override is taken from where the app started,
    /// once, never from whatever folder is current later (an agent's
    /// workspace, Windows' neutral folder): its homes and launchers are
    /// absolute, so `-profile` is no option either.
    #[test]
    fn a_relative_override_is_taken_from_where_the_app_started() {
        let launch = PathBuf::from("/launch");
        let started = || Some(launch.clone());
        let system = || -> Option<PathBuf> { panic!("not looked up") };
        assert_eq!(
            app_from(Some("isolated".into()), started, system),
            Some(launch.join("isolated"))
        );
        assert_eq!(
            app_from(Some("-profile".into()), started, system),
            Some(launch.join("-profile"))
        );
        let absolute = std::env::temp_dir().join("iso");
        assert_eq!(
            app_from(
                Some(absolute.clone().into_os_string()),
                || -> Option<PathBuf> { panic!("not needed") },
                system
            ),
            Some(absolute)
        );
        // The process's start folder is read once.
        assert_eq!(start_dir(), start_dir());
    }

    /// CodeRabbit r2: with no start folder (the process started in one
    /// that was removed) a relative override has no folder at all, never
    /// the relative path; an absolute one still doesn't need it.
    #[test]
    fn a_relative_override_without_a_start_folder_is_no_folder() {
        let system = || -> Option<PathBuf> { panic!("not looked up") };
        assert_eq!(app_from(Some("isolated".into()), || None, system), None);
        let absolute = std::env::temp_dir().join("iso");
        assert_eq!(
            app_from(Some(absolute.clone().into_os_string()), || None, system),
            Some(absolute)
        );
    }

    /// A drive-relative override (`C:iso`) stays relative when joined to the
    /// start folder: it is no folder either, never a relative path.
    #[cfg(windows)]
    #[test]
    fn a_drive_relative_override_is_no_folder() {
        let system = || -> Option<PathBuf> { panic!("not looked up") };
        let started = || Some(PathBuf::from(r"D:\launch"));
        assert_eq!(app_from(Some("C:iso".into()), started, system), None);
        assert_eq!(
            app_from(Some(r"\iso".into()), started, system),
            Some(PathBuf::from(r"D:\iso"))
        );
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
