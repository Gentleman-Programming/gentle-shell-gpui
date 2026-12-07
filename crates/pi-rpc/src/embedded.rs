//! The Gentle Shell shipped inside the app: a `shell/` folder with its own
//! Node and `gentle-pi`, beside the program (Linux, Windows) or in the macOS
//! bundle's `Contents/Resources`. When present it is always the one used
//! (only `GENTLE_SHELL_BIN` overrides it), with homes of its own under the
//! app's data folder, never `~/.gentle-shell`.
//!
//! HOME (USERPROFILE) stays the user's, so the agent keeps their git and ssh
//! configuration: every other place its setup, gentle-ai and npm would write
//! under it is moved to that home through its own variable ([`EmbeddedInstall::env`]).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The app's data folder override (`crates/app/src/shared/data_dir.rs`).
/// `gentle-shell-server` inherits it from the isolated app that starts it,
/// so both reach the same home.
const DATA_DIR_OVERRIDE: &str = "GENTLE_SHELL_GPUI_DATA_DIR";

/// A complete `shell/` payload and the home its Gentle Shell keeps state
/// in. It starts `node gentle-shell.mjs` directly: no generated launcher
/// script, whose absolute paths would not survive moving the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmbeddedInstall {
    root: PathBuf,
    node: PathBuf,
    engram: Option<PathBuf>,
    home: PathBuf,
}

impl EmbeddedInstall {
    #[cfg(test)]
    pub(crate) fn new(root: PathBuf, node: PathBuf, home: PathBuf) -> Self {
        Self {
            root,
            node,
            engram: None,
            home,
        }
    }

    /// The `shell/` folder.
    pub(crate) fn root(&self) -> PathBuf {
        self.root.clone()
    }

    pub(crate) fn node(&self) -> PathBuf {
        self.node.clone()
    }

    /// The Engram it ships (`engram/engram`, `engram\engram.exe` on
    /// Windows), when there is one.
    pub(crate) fn engram(&self) -> Option<PathBuf> {
        self.engram.clone()
    }

    pub(crate) fn package(&self) -> PathBuf {
        self.root.join("node_modules").join("gentle-pi")
    }

    pub(crate) fn cli(&self) -> PathBuf {
        self.package().join("bin").join("gentle-shell.mjs")
    }

    /// `GENTLE_SHELL_HOME` and `GENTLE_PI_CONFIG_HOME` of its launch. Its
    /// home, `<app data dir>/shell`, is laid out like `~/.gentle-shell`:
    /// `agent/`, `gentle-ai/` and `config.json`.
    pub(crate) fn homes(&self) -> crate::Homes {
        crate::Homes {
            agent: self.home.join("agent"),
            config: self.home.join("gentle-ai"),
        }
    }

    /// Its launcher config (`GENTLE_SHELL_CONFIG`), where `provisioned` and
    /// the home mode live.
    pub(crate) fn config_file(&self) -> PathBuf {
        self.home.join("config.json")
    }

    /// Its homes for Pi, gentle-pi and the launcher; gentle-ai's own state
    /// (`state.json`, `telemetry.json`, `backups/`; else `~/.gentle-ai`),
    /// its gentle-pi config folder (else `~/.pi/gentle-ai`) and no
    /// self-update; npm's global prefix (else its Node's folder, inside
    /// `shell/`) and cache (else `~/.npm`); Gentle Tower's sessions folder
    /// (else `~/.gentle-shell/tower/sessions`); the Engram it ships, when it
    /// ships one, for gentle-ai (which would install one) and gentle-engram.
    /// Memory itself stays the user's Engram (its data folder and server).
    /// `PATH` = its Node's folder, then `path` (the app's PATH), then the
    /// global prefix's commands, last so a tool installed with
    /// `npm install -g` from a session runs without shadowing one the user
    /// already has. The rest of the app's environment is inherited.
    /// npm's global prefix, in its home rather than inside `shell/`.
    fn npm_global(&self) -> PathBuf {
        self.home.join("npm-global")
    }

    /// Where `npm install -g` puts commands under that prefix: `bin/` on
    /// Unix, the prefix itself on Windows.
    fn npm_global_bin(&self) -> PathBuf {
        if cfg!(windows) {
            self.npm_global()
        } else {
            self.npm_global().join("bin")
        }
    }

    pub(crate) fn env(&self, path: &OsStr) -> Vec<(String, OsString)> {
        let homes = self.homes();
        let own = self.node.parent().map(Path::to_path_buf);
        let path = crate::launch::merge_dirs(
            own.into_iter()
                .chain(std::env::split_paths(path))
                .chain([self.npm_global_bin()]),
        )
        .unwrap_or_else(|| path.to_os_string());
        let engram = self.engram().into_iter().flat_map(|engram| {
            ["GENTLE_AI_ENGRAM_BIN", "ENGRAM_BIN"].map(|key| (key, engram.clone().into_os_string()))
        });
        [
            ("GENTLE_SHELL_HOME", homes.agent.clone().into_os_string()),
            ("PI_CODING_AGENT_DIR", homes.agent.clone().into_os_string()),
            ("GENTLE_PI_AGENT_HOME", homes.agent.into_os_string()),
            (
                "GENTLE_PI_CONFIG_HOME",
                homes.config.clone().into_os_string(),
            ),
            ("GENTLE_SHELL_CONFIG", self.config_file().into_os_string()),
            (
                "GENTLE_AI_HOME",
                self.home.join("gentle-ai-state").into_os_string(),
            ),
            ("GENTLE_AI_PI_CONFIG_DIR", homes.config.into_os_string()),
            ("GENTLE_AI_NO_SELF_UPDATE", "1".into()),
            ("npm_config_prefix", self.npm_global().into_os_string()),
            (
                "npm_config_cache",
                self.home.join("npm-cache").into_os_string(),
            ),
            (
                "GENTLE_TOWER_HOME",
                self.home.join("tower").join("sessions").into_os_string(),
            ),
            ("PATH", path),
        ]
        .into_iter()
        .chain(engram)
        .map(|(key, value)| (key.to_string(), value))
        .collect()
    }
}

/// The payload this program ships with, found from its own path (the app
/// and `gentle-shell-server` beside it find the same one), with its home.
/// `None` without a complete payload, or without a data folder for its home.
pub(crate) fn install() -> Option<EmbeddedInstall> {
    let exe = std::env::current_exe().ok()?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    install_at(&exe, home, cfg!(windows), cfg!(target_os = "macos"))
}

/// [`install`] for the program at `exe`: `<exe dir>/shell`, then on macOS
/// `<exe dir>/../Resources/shell` (`Contents/MacOS` → `Contents/Resources`).
/// A payload counts only with its Node (`node/bin/node`, or `node/node.exe`
/// on Windows) and `gentle-shell.mjs`; its Engram (`engram/engram[.exe]`)
/// is optional.
fn install_at(
    exe: &Path,
    home: impl FnOnce() -> Option<PathBuf>,
    windows: bool,
    macos: bool,
) -> Option<EmbeddedInstall> {
    let dir = exe.parent()?;
    let mut candidates = vec![dir.join("shell")];
    if macos && let Some(contents) = dir.parent() {
        candidates.push(contents.join("Resources").join("shell"));
    }
    let (root, node) = candidates.into_iter().find_map(|root| {
        let node = if windows {
            root.join("node").join("node.exe")
        } else {
            root.join("node").join("bin").join("node")
        };
        let complete = node.is_file()
            && root
                .join("node_modules")
                .join("gentle-pi")
                .join("bin")
                .join("gentle-shell.mjs")
                .is_file();
        complete.then_some((root, node))
    })?;
    let engram = root
        .join("engram")
        .join(if windows { "engram.exe" } else { "engram" });
    Some(EmbeddedInstall {
        engram: engram.is_file().then_some(engram),
        root,
        node,
        home: home()?,
    })
}

/// `<app data dir>/shell`.
fn home() -> Option<PathBuf> {
    home_in(std::env::var_os(DATA_DIR_OVERRIDE), system_data_dir())
}

/// The app's data folder (`GENTLE_SHELL_GPUI_DATA_DIR` when not empty, else
/// `<system data dir>/gentle-shell-gpui`, as the app's `data_dir::app`)
/// joined with `shell`.
fn home_in(over: Option<OsString>, system: Option<PathBuf>) -> Option<PathBuf> {
    let app = match over {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => system?.join("gentle-shell-gpui"),
    };
    Some(app.join("shell"))
}

#[cfg(unix)]
fn env_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// The system data folder as the app's `dirs::data_dir` finds it.
#[cfg(target_os = "macos")]
fn system_data_dir() -> Option<PathBuf> {
    env_home().map(|home| home.join("Library").join("Application Support"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_data_dir() -> Option<PathBuf> {
    xdg_data_dir(std::env::var_os("XDG_DATA_HOME"), env_home())
}

/// `$XDG_DATA_HOME` when absolute, else `~/.local/share`.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_data_dir(xdg: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match xdg.map(PathBuf::from).filter(|dir| dir.is_absolute()) {
        Some(dir) => Some(dir),
        None => home.map(|home| home.join(".local").join("share")),
    }
}

/// The roaming AppData known folder, as `dirs::data_dir` reads it.
#[cfg(windows)]
fn system_data_dir() -> Option<PathBuf> {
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
fn system_data_dir() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("pi-rpc-embedded-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    /// A complete `shell/` at `root`, its Node laid out for `windows` or not.
    fn payload(root: &Path, windows: bool) -> PathBuf {
        let node = if windows {
            root.join("node").join("node.exe")
        } else {
            root.join("node").join("bin").join("node")
        };
        touch(&node);
        touch(&cli_of(root));
        node
    }

    fn cli_of(root: &Path) -> PathBuf {
        ["node_modules", "gentle-pi", "bin", "gentle-shell.mjs"]
            .iter()
            .fold(root.to_path_buf(), |path, part| path.join(part))
    }

    fn home() -> Option<PathBuf> {
        Some(PathBuf::from("/data/gentle-shell-gpui/shell"))
    }

    #[test]
    fn the_payload_is_found_beside_the_program() {
        let dir = scratch("beside");
        let exe = dir.0.join("app").join("gentle-shell-gpui");
        for windows in [false, true] {
            let root = dir.0.join("app").join("shell");
            let _ = std::fs::remove_dir_all(&root);
            let node = payload(&root, windows);
            let found = install_at(&exe, home, windows, false).expect("embedded");
            assert_eq!(found.root(), root);
            assert_eq!(found.node(), node);
            assert_eq!(found.cli(), cli_of(&root));
            assert_eq!(found.package(), root.join("node_modules").join("gentle-pi"));
        }
    }

    #[test]
    fn the_mac_bundle_keeps_it_in_its_resources() {
        let dir = scratch("bundle");
        let contents = dir.0.join("Gentle Shell.app").join("Contents");
        let exe = contents.join("MacOS").join("gentle-shell-server");
        let root = contents.join("Resources").join("shell");
        payload(&root, false);
        let found = install_at(&exe, home, false, true).expect("embedded");
        assert_eq!(found.root(), root);
        // Only the macOS bundle looks there.
        assert_eq!(install_at(&exe, home, false, false), None);
    }

    #[test]
    fn an_incomplete_payload_or_no_home_is_ignored() {
        let dir = scratch("incomplete");
        let exe = dir.0.join("gentle-shell-gpui");
        assert_eq!(install_at(&exe, home, false, false), None);
        let root = dir.0.join("shell");
        let node = payload(&root, false);
        std::fs::remove_file(cli_of(&root)).unwrap();
        assert_eq!(install_at(&exe, home, false, false), None);
        touch(&cli_of(&root));
        std::fs::remove_file(&node).unwrap();
        assert_eq!(install_at(&exe, home, false, false), None);
        // Windows' Node in a Unix build is not this platform's.
        touch(&root.join("node").join("node.exe"));
        assert_eq!(install_at(&exe, home, false, false), None);
        touch(&node);
        assert!(install_at(&exe, home, false, false).is_some());
        assert_eq!(install_at(&exe, || None, false, false), None);
    }

    #[test]
    fn its_homes_are_its_own() {
        let dir = scratch("homes");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell"), false);
        let found = install_at(&exe, home, false, false).unwrap();
        let home = home().unwrap();
        assert_eq!(
            found.homes(),
            crate::Homes {
                agent: home.join("agent"),
                config: home.join("gentle-ai"),
            }
        );
        assert_eq!(found.config_file(), home.join("config.json"));
    }

    #[test]
    fn the_home_follows_the_app_data_folder() {
        let system = Some(PathBuf::from("/data"));
        let app = PathBuf::from("/data")
            .join("gentle-shell-gpui")
            .join("shell");
        assert_eq!(home_in(None, system.clone()), Some(app.clone()));
        // An empty override is no override, as the app reads it.
        assert_eq!(home_in(Some(OsString::new()), system.clone()), Some(app));
        // An isolated app (`GENTLE_SHELL_GPUI_DATA_DIR`) has its own.
        assert_eq!(
            home_in(Some("/tmp/iso".into()), system),
            Some(PathBuf::from("/tmp/iso").join("shell"))
        );
        assert_eq!(
            home_in(Some("/tmp/iso".into()), None),
            Some(PathBuf::from("/tmp/iso").join("shell"))
        );
        assert_eq!(home_in(None, None), None);
    }

    fn env_of(env: &[(String, OsString)], key: &str) -> Option<PathBuf> {
        env.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| PathBuf::from(value))
    }

    /// S3: what the first run's setup, gentle-ai and npm write goes to its
    /// home, never to the user's (`~/.gentle-ai`, `~/.pi/gentle-ai`,
    /// `~/.npm`, `~/.gentle-shell/tower`) nor into `shell/` (npm's default
    /// global prefix is its Node's folder). HOME stays the user's, so the
    /// agent keeps their git and ssh configuration.
    #[test]
    fn every_redirected_write_lands_in_its_home() {
        let dir = scratch("env");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell"), false);
        let found = install_at(&exe, home, false, false).unwrap();
        let home = home().unwrap();
        let env = found.env(OsStr::new("/usr/bin"));
        for (key, path) in [
            ("GENTLE_SHELL_HOME", home.join("agent")),
            ("PI_CODING_AGENT_DIR", home.join("agent")),
            ("GENTLE_PI_AGENT_HOME", home.join("agent")),
            ("GENTLE_PI_CONFIG_HOME", home.join("gentle-ai")),
            ("GENTLE_SHELL_CONFIG", home.join("config.json")),
            ("GENTLE_AI_HOME", home.join("gentle-ai-state")),
            ("GENTLE_AI_PI_CONFIG_DIR", home.join("gentle-ai")),
            ("npm_config_prefix", home.join("npm-global")),
            ("npm_config_cache", home.join("npm-cache")),
            ("GENTLE_TOWER_HOME", home.join("tower").join("sessions")),
        ] {
            assert_eq!(env_of(&env, key), Some(path), "{key}");
        }
        assert_eq!(
            env_of(&env, "GENTLE_AI_NO_SELF_UPDATE"),
            Some(PathBuf::from("1"))
        );
        for (key, value) in &env {
            if key != "PATH" && key != "GENTLE_AI_NO_SELF_UPDATE" {
                assert!(Path::new(value).starts_with(&home), "{key} = {value:?}");
            }
        }
        for key in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
            assert_eq!(env_of(&env, key), None, "{key}");
        }
        // Without a shipped Engram, none is named.
        assert_eq!(env_of(&env, "GENTLE_AI_ENGRAM_BIN"), None);
        assert_eq!(env_of(&env, "ENGRAM_BIN"), None);
    }

    /// A tool a session installs with `npm install -g` lands under the
    /// redirected prefix, so its commands are on `PATH`, after the app's
    /// own entries so they never shadow the user's tools.
    #[test]
    fn global_npm_commands_are_on_its_path() {
        let dir = scratch("path");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell"), false);
        let found = install_at(&exe, home, false, false).unwrap();
        let env = found.env(OsStr::new("/usr/bin"));
        let path = env_of(&env, "PATH").unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(path.as_os_str()).collect();
        let global = home().unwrap().join("npm-global");
        let global_bin = if cfg!(windows) {
            global
        } else {
            global.join("bin")
        };
        assert_eq!(
            dirs,
            vec![
                found.node().parent().unwrap().to_path_buf(),
                PathBuf::from("/usr/bin"),
                global_bin
            ]
        );
    }

    /// S8: the Engram in `shell/engram/` is the one gentle-ai and
    /// gentle-engram run, so setup installs none under the user's home.
    #[test]
    fn a_shipped_engram_is_the_one_it_runs() {
        let dir = scratch("engram");
        let exe = dir.0.join("app").join("gentle-shell-gpui");
        for (windows, name) in [(false, "engram"), (true, "engram.exe")] {
            let root = dir.0.join("app").join("shell");
            let _ = std::fs::remove_dir_all(&root);
            payload(&root, windows);
            let engram = root.join("engram").join(name);
            touch(&engram);
            let found = install_at(&exe, home, windows, false).unwrap();
            assert_eq!(found.engram(), Some(engram.clone()));
            let env = found.env(OsStr::new(""));
            assert_eq!(env_of(&env, "GENTLE_AI_ENGRAM_BIN"), Some(engram.clone()));
            assert_eq!(env_of(&env, "ENGRAM_BIN"), Some(engram));
            // Memory stays the user's Engram: no data folder or port of its own.
            for key in [
                "ENGRAM_DATA_DIR",
                "ENGRAM_URL",
                "ENGRAM_PORT",
                "ENGRAM_SERVER_MODE",
            ] {
                assert_eq!(env_of(&env, key), None, "{key}");
            }
        }
        // Another platform's Engram, or a folder in its place, is not one.
        let root = dir.0.join("app").join("shell");
        let _ = std::fs::remove_dir_all(&root);
        payload(&root, false);
        touch(&root.join("engram").join("engram.exe"));
        std::fs::create_dir_all(root.join("engram").join("engram")).unwrap();
        let found = install_at(&exe, home, false, false).unwrap();
        assert_eq!(found.engram(), None);
        assert_eq!(env_of(&found.env(OsStr::new("")), "ENGRAM_BIN"), None);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn the_linux_data_folder_is_xdg_like_the_app_reads_it() {
        let home = Some(PathBuf::from("/home/me"));
        assert_eq!(
            xdg_data_dir(None, home.clone()),
            Some(PathBuf::from("/home/me/.local/share"))
        );
        assert_eq!(
            xdg_data_dir(Some("/xdg".into()), home.clone()),
            Some(PathBuf::from("/xdg"))
        );
        // A relative XDG folder is ignored, as `dirs` does.
        assert_eq!(
            xdg_data_dir(Some("rel".into()), home),
            Some(PathBuf::from("/home/me/.local/share"))
        );
        assert_eq!(xdg_data_dir(None, None), None);
    }
}
