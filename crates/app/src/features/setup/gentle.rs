//! Gentle Shell itself: the launcher (`npm install -g gentle-pi`), its
//! one-time `setup`, and the npm prefix decision that keeps sudo out of it.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::probe::{
    Version, capture, go_version, output_of, parse_version, run_logged, show_version,
};
use super::{
    Fix, Log, MIN_GENTLE_SHELL, MIN_GO, MIN_PI, Need, Status, Words, prefix_bin, refresh_paths,
    toolchain_dir, user_home,
};

/// The first launcher with `gentle-shell upgrade`: an older install is
/// replaced with npm instead.
const UPGRADE_SINCE: Version = (4, 1, 0);

/// What `gentle-shell --version` reported.
#[derive(Debug, Clone, PartialEq)]
pub struct LauncherVersion {
    pub gentle_shell: String,
    pub pi: Option<String>,
    pub home_mode: Option<String>,
    pub home_dir: Option<PathBuf>,
}

/// `gentle-shell 4.6.0` / `pi 1.5.0|not found` / `home <mode> <dir>`.
pub fn parse_launcher_version(text: &str) -> Option<LauncherVersion> {
    let mut version = LauncherVersion {
        gentle_shell: String::new(),
        pi: None,
        home_mode: None,
        home_dir: None,
    };
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("gentle-shell ") {
            version.gentle_shell = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("pi ") {
            version.pi = Some(v.trim().to_string()).filter(|v| v != "not found");
        } else if let Some(rest) = line.strip_prefix("home ") {
            let (mode, dir) = rest.split_once(' ').unwrap_or((rest, ""));
            version.home_mode = Some(mode.to_string());
            version.home_dir =
                Some(PathBuf::from(dir.trim())).filter(|d| !d.as_os_str().is_empty());
        }
    }
    (!version.gentle_shell.is_empty()).then_some(version)
}

/// The resolved launcher and what it reports, probed once per check run.
pub struct Launcher {
    pub spec: pi_rpc::LaunchSpec,
    pub version: Option<LauncherVersion>,
}

pub fn launcher() -> Result<Launcher, String> {
    let spec = crate::features::backend::home_shell_spec().map_err(|e| format!("{e:#}"))?;
    let version = pi_rpc::version_output(&spec)
        .as_deref()
        .and_then(parse_launcher_version);
    Ok(Launcher { spec, version })
}

pub fn check_gentle_shell(launcher: &Result<Launcher, String>, words: &Words) -> (Status, Fix) {
    let launcher = match launcher {
        Ok(launcher) => launcher,
        Err(_) => {
            return (Status::Missing(words.shell_missing.clone()), Fix::Auto);
        }
    };
    let Some(version) = &launcher.version else {
        if launcher.spec.embedded() {
            return (Status::Failed(embedded_broken(launcher, words)), Fix::None);
        }
        let stderr = pi_rpc::version_stderr(&launcher.spec);
        return (
            Status::Failed(gentle_core::setup::failed_version(
                &launcher.spec.launcher,
                stderr.as_deref(),
                &|key| words.text(key),
            )),
            Fix::Auto,
        );
    };
    let (status, fix) = launcher_status(version, words);
    // The app's update replaces the Gentle Shell shipped in it.
    let fix = if launcher.spec.embedded() {
        Fix::None
    } else {
        fix
    };
    (status, fix)
}

/// A Gentle Shell shipped in the app that doesn't answer `--version`: the
/// app is what repairs it (reinstalled or updated), never its launcher or
/// the Gentle Shell installer; its own error follows.
fn embedded_broken(launcher: &Launcher, words: &Words) -> String {
    let stderr = pi_rpc::version_stderr(&launcher.spec);
    format!(
        "{} {}",
        words.shell_embedded_broken,
        gentle_core::setup::failed_version(&launcher.spec.launcher, stderr.as_deref(), &|key| {
            words.text(key)
        })
    )
}

/// What a launcher's `--version` says about it: Pi next to it, Pi's floor,
/// and Gentle Shell's own floor (Gentle Desktop). A version that doesn't
/// parse (a source checkout) is not called outdated.
fn launcher_status(version: &LauncherVersion, words: &Words) -> (Status, Fix) {
    let Some(pi) = &version.pi else {
        return (Status::Failed(words.shell_no_pi.clone()), Fix::Auto);
    };
    let shell = &version.gentle_shell;
    if parse_version(shell).is_some_and(|v| v < MIN_GENTLE_SHELL) {
        return (
            Status::Outdated(format!(
                "gentle-shell {shell} — {} {} {} {}",
                words.needs,
                show_version(MIN_GENTLE_SHELL),
                words.or_newer,
                words.for_desktop
            )),
            Fix::Auto,
        );
    }
    match parse_version(pi) {
        Some(v) if v >= MIN_PI => (
            Status::Ok(format!("gentle-shell {shell} · pi {pi}")),
            Fix::None,
        ),
        _ => (
            Status::Outdated(format!(
                "pi {pi} — {} {} {}",
                words.needs,
                show_version(MIN_PI),
                words.or_newer
            )),
            Fix::Auto,
        ),
    }
}

// ── npm prefix ─────────────────────────────────────────────────────────────

/// Where `npm install -g` should go: `None` for npm's own global prefix (the
/// managed Node's is always writable), else the app's user prefix.
pub fn choose_prefix(
    npm: &Path,
    managed_node: Option<&Path>,
    global_writable: impl FnOnce() -> bool,
    user_prefix: &Path,
) -> Option<PathBuf> {
    if managed_node.is_some_and(|dir| npm.starts_with(dir)) || global_writable() {
        None
    } else {
        Some(user_prefix.to_path_buf())
    }
}

fn writable(dir: &Path) -> bool {
    // The nearest existing folder decides: npm creates the rest.
    let Some(dir) = dir.ancestors().find(|d| d.is_dir()) else {
        return false;
    };
    let probe = dir.join(format!(".gentle-shell-write-test-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Whether `npm install -g` can write npm's global prefix without sudo.
fn global_prefix_writable(npm: &Path) -> bool {
    let Some(prefix) = output_of(npm, &["prefix", "-g"]).map(PathBuf::from) else {
        return false;
    };
    let dirs = if cfg!(windows) {
        vec![prefix.join("node_modules"), prefix]
    } else {
        vec![prefix.join("lib").join("node_modules"), prefix.join("bin")]
    };
    dirs.iter().all(|d| writable(d))
}

/// The prefix a global npm install should use (see `choose_prefix`).
pub fn install_prefix(npm: &Path) -> Option<PathBuf> {
    let toolchain = toolchain_dir()?;
    choose_prefix(
        npm,
        Some(&toolchain.join("node")),
        || global_prefix_writable(npm),
        &toolchain.join("npm-global"),
    )
}

/// Install with npm or upgrade the chosen launcher, but never put a second
/// copy behind a broken self-contained or managed launcher.
pub fn install_gentle_shell(log: &Log, words: &Words) -> Result<(), String> {
    install_found(launcher().ok(), log, words)
}

fn installation_action(
    found: Option<&Launcher>,
    words: &Words,
) -> Result<gentle_core::setup::InstallAction, String> {
    let protected = found.is_some_and(|launcher| {
        launcher.version.is_none() && launcher.spec.requires_installer_repair()
    });
    let stderr = found
        .filter(|_| protected)
        .and_then(|launcher| pi_rpc::version_stderr(&launcher.spec));
    gentle_core::setup::install_action(
        found.map(|launcher| gentle_core::setup::Launcher {
            path: &launcher.spec.launcher,
            can_upgrade: launcher.version.as_ref().map(|version| {
                parse_version(&version.gentle_shell).is_some_and(|v| v >= UPGRADE_SINCE)
            }),
            protected,
            stderr: stderr.as_deref(),
        }),
        &|key| words.text(key),
    )
}

fn install_found(found: Option<Launcher>, log: &Log, words: &Words) -> Result<(), String> {
    // Never a second copy beside, or an upgrade of, the Shell in the app.
    if let Some(launcher) = found.as_ref().filter(|l| l.spec.embedded()) {
        return Err(match launcher.version {
            Some(_) => words.shell_embedded.clone(),
            None => embedded_broken(launcher, words),
        });
    }
    match (installation_action(found.as_ref(), words)?, found.as_ref()) {
        (gentle_core::setup::InstallAction::Upgrade, Some(launcher)) => {
            return upgrade_gentle_shell(&launcher.spec, log, words);
        }
        (gentle_core::setup::InstallAction::Upgrade, None) => {
            unreachable!("an upgrade requires a resolved launcher")
        }
        (gentle_core::setup::InstallAction::Npm, _) => {}
    }
    if cfg!(windows) {
        let go = pi_rpc::find_program("go")
            .and_then(|go| output_of(&go, &["version"]))
            .and_then(|out| go_version(&out));
        if go.is_none_or(|v: Version| v < MIN_GO) {
            return Err(format!(
                "{} {} {}",
                words.shell_needs_go_prefix,
                show_version(MIN_GO),
                words.shell_needs_go_suffix
            ));
        }
    }
    let npm = pi_rpc::find_program("npm").ok_or_else(|| words.shell_no_npm.clone())?;
    let mut command = pi_rpc::command(&npm);
    command.args([
        "install",
        "-g",
        "gentle-pi",
        "--allow-scripts=gentle-pi",
        "--foreground-scripts",
    ]);
    if let Some(prefix) = install_prefix(&npm) {
        log(format!(
            "{} {} {}",
            words.shell_admin_prefix,
            prefix.display(),
            words.shell_admin_suffix
        ));
        std::fs::create_dir_all(prefix_bin(&prefix, cfg!(windows)))
            .map_err(|e| format!("{} {}: {e}", words.error_create, prefix.display()))?;
        command.arg("--prefix").arg(&prefix);
    }
    log(words.shell_npm_installing.clone());
    run_logged(command, "npm install -g gentle-pi", log, words)?;
    refresh_paths();
    let spec = pi_rpc::resolve_backend(&user_home())
        .map_err(|_| words.shell_installed_off_path.clone())?;
    log(format!("{} {}.", words.shell_at, spec.launcher.display()));
    Ok(())
}

/// `gentle-shell upgrade` along the launcher's own channel, then the same
/// check again against the launcher the app resolves now.
fn upgrade_gentle_shell(spec: &pi_rpc::LaunchSpec, log: &Log, words: &Words) -> Result<(), String> {
    if spec.embedded() {
        return Err(words.shell_embedded.clone());
    }
    log(format!(
        "{} {} {}",
        words.shell_upgrading_prefix,
        spec.launcher.display(),
        words.shell_upgrading_suffix
    ));
    run_logged(
        spec.launcher_command(["upgrade"]),
        "gentle-shell upgrade",
        log,
        words,
    )?;
    refresh_paths();
    match check_gentle_shell(&launcher(), words) {
        (Status::Ok(found), _) => {
            log(format!("{} {found}.", words.shell_now_running));
            Ok(())
        }
        (Status::Missing(why) | Status::Outdated(why) | Status::Failed(why), _) => {
            Err(format!("{} {why}", words.shell_upgrade_failed))
        }
    }
}

// ── Setup marker ───────────────────────────────────────────────────────────

/// How `~/.gentle-shell/config.json` `provisioned[<home>]` compares with the
/// installed gentle-pi (launcher `needsProvisioning`).
#[derive(Debug, Clone, PartialEq)]
pub enum Marker {
    Match { at: String },
    Missing,
    StalePin { recorded: String },
    StaleGentlePi { recorded: Option<String> },
}

/// `pin` is `None` when it can't be read; then only gentle-pi is compared.
pub fn marker_state(config: &Value, home_key: &str, pin: Option<&str>, gentle_pi: &str) -> Marker {
    let entry = &config["provisioned"][home_key];
    let (Some(gentle_ai), Some(at)) = (entry["gentleAi"].as_str(), entry["at"].as_str()) else {
        return Marker::Missing;
    };
    if pin.is_some_and(|pin| pin != gentle_ai) {
        return Marker::StalePin {
            recorded: gentle_ai.to_string(),
        };
    }
    match entry["gentlePi"].as_str() {
        Some(v) if v == gentle_pi => Marker::Match { at: at.to_string() },
        recorded => Marker::StaleGentlePi {
            recorded: recorded.map(str::to_string),
        },
    }
}

/// `export const INSTALLER_VERSION = "4.3.1";` → `4.3.1`.
pub fn installer_pin(source: &str) -> Option<String> {
    let re = regex::Regex::new(r#"INSTALLER_VERSION\s*=\s*["']([^"']+)["']"#).ok()?;
    Some(re.captures(source)?[1].to_string())
}

/// The gentle-ai pin of the installed gentle-pi (launcher `resolveSetupGentleAiPin`).
fn gentle_ai_pin(root: Option<&Path>) -> Option<String> {
    if let Ok(pin) = std::env::var("GENTLE_SHELL_GENTLE_AI_PIN")
        && !pin.is_empty()
    {
        return Some(pin);
    }
    let root = root?;
    if let Ok(source) =
        std::fs::read_to_string(root.join("scripts").join("gentle-ai-installer.mjs"))
        && let Some(pin) = installer_pin(&source)
    {
        return Some(pin);
    }
    std::fs::read_dir(root.join(".gentle-ai"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_prefix('v')
                .map(str::to_string)
        })
        .max_by_key(|v| parse_version(v))
}

/// Node's `realpath` of the home (no `\\?\` prefix on Windows).
fn home_key(dir: &Path) -> String {
    dunce::canonicalize(dir)
        .unwrap_or_else(|_| dunce::simplified(dir).to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `settings.json` `packages` lists `name` (string or `{source}` entries).
pub fn lists_package(agent: &Path, name: &str) -> bool {
    read_json(&agent.join("settings.json")).is_some_and(|settings| settings_list(&settings, name))
}

/// Whether a `settings.json` value's `packages` lists `name`.
pub fn settings_list(settings: &Value, name: &str) -> bool {
    settings["packages"].as_array().is_some_and(|packages| {
        packages
            .iter()
            .filter_map(|p| p.as_str().or(p["source"].as_str()))
            .any(|source| crate::features::settings::npm_name(source) == Some(name))
    })
}

pub fn check_setup(launcher: &Result<Launcher, String>, words: &Words) -> (Status, Fix) {
    let embedded = launcher.as_ref().is_ok_and(|l| l.spec.embedded());
    let migrated_from = embedded.then(pi_rpc::embedded_migrated_from).flatten();
    check_setup_in(
        launcher,
        words,
        &pi_rpc::launcher_config_path(),
        migrated_from.as_deref(),
    )
}

/// [`check_setup`] with the launcher config at `config` and, for the
/// embedded Shell, the agent dir its home was migrated from (its marker's,
/// `pi_rpc::embedded_migrated_from`).
pub fn check_setup_in(
    launcher: &Result<Launcher, String>,
    words: &Words,
    config: &Path,
    migrated_from: Option<&Path>,
) -> (Status, Fix) {
    let Some((launcher, version)) = launcher
        .as_ref()
        .ok()
        .and_then(|l| Some((l, l.version.as_ref()?)))
    else {
        if let Ok(launcher) = launcher
            && launcher.spec.embedded()
        {
            return (Status::Failed(embedded_broken(launcher, words)), Fix::None);
        }
        return (Status::Missing(words.setup_needs_shell.clone()), Fix::Auto);
    };
    let home = version
        .home_dir
        .clone()
        .unwrap_or_else(|| pi_rpc::resolve_homes().agent);
    // `--link` homes are the user's own Pi home: setup runs but records nothing.
    if version.home_mode.as_deref() == Some("link") {
        return if lists_package(&home, "gentle-engram") {
            (
                Status::Ok(format!("{} {}", words.setup_linked, home.display())),
                Fix::None,
            )
        } else {
            (
                Status::Missing(format!("{} {}", home.display(), words.setup_isnt_set_up)),
                Fix::Auto,
            )
        };
    }
    let config = read_json(config).unwrap_or(Value::Null);
    let root = pi_rpc::gentle_pi_root(&launcher.spec);
    let pin = gentle_ai_pin(root.as_deref());
    let marker = marker_state(
        &config,
        &home_key(&home),
        pin.as_deref(),
        &version.gentle_shell,
    );
    let marker = match launcher.spec.embedded() {
        // Its home came from one the user had set up: the migration ran and
        // brought that home's packages (the `--link` setup criterion above).
        true => embedded_marker(marker, migrated_set_up(migrated_from, &home)),
        false => marker,
    };
    marker_row(marker, pin.as_deref(), &version.gentle_shell, words)
}

/// Whether the embedded Shell's home `home` was migrated from one the
/// previous install had set up: `migrated_from` (the agent dir its marker
/// names) is another folder that exists and lists gentle-engram (the
/// `--link` setup criterion), and so does its copy. A new user's marker
/// names a home that never existed (or one nobody set up), so their own
/// setup, cut short after it listed gentle-engram, still counts as not done.
pub fn migrated_set_up(migrated_from: Option<&Path>, home: &Path) -> bool {
    migrated_from.is_some_and(|old| {
        old.is_dir() && home_key(old) != home_key(home) && lists_package(old, "gentle-engram")
    }) && lists_package(home, "gentle-engram")
}

/// The embedded Shell's marker: a home with no record that was migrated
/// from one set up by the previous install (`migrated_set_up`; a `--link`
/// home records nothing) was set up, by an older gentle-pi.
pub fn embedded_marker(marker: Marker, migrated_set_up: bool) -> Marker {
    match marker {
        Marker::Missing if migrated_set_up => Marker::StaleGentlePi { recorded: None },
        marker => marker,
    }
}

/// Whether the Setup row in `status` holds up onboarding. The embedded
/// Shell's gentle-pi is the one the app ships, so a home set up before (by
/// the previous install it was migrated from, or by the app's previous
/// version) is outdated after every app update that moves it; the launcher
/// brings it up to date by itself when the first agent starts (its
/// `needsProvisioning`, which [`marker_state`] mirrors), so it can wait
/// like any recommended step. A home never set up stays required.
pub fn setup_need(embedded: bool, status: &Status) -> Need {
    match (embedded, status) {
        (true, Status::Outdated(_)) => Need::Recommended,
        _ => Need::Required,
    }
}

/// The Setup row for `marker`, with gentle-ai's `pin` and the `installed`
/// gentle-pi.
fn marker_row(marker: Marker, pin: Option<&str>, installed: &str, words: &Words) -> (Status, Fix) {
    match marker {
        Marker::Match { at } => (
            Status::Ok(format!(
                "Gentle AI {} {} {}",
                pin.unwrap_or(&words.setup_companion),
                words.setup_set_up_at,
                at.get(..10).unwrap_or(&at)
            )),
            Fix::None,
        ),
        Marker::Missing => (Status::Missing(words.setup_not_yet.clone()), Fix::Auto),
        Marker::StalePin { recorded } => (
            Status::Outdated(format!(
                "{} {recorded}{} {}",
                words.setup_stale_pin,
                words.setup_now_pins,
                pin.unwrap_or_default()
            )),
            Fix::Auto,
        ),
        Marker::StaleGentlePi { recorded } => (
            Status::Outdated(format!(
                "{} {}; {} {}",
                words.setup_stale_gentle_pi,
                recorded.as_deref().unwrap_or(&words.setup_older_version),
                installed,
                words.setup_is_installed
            )),
            Fix::Auto,
        ),
    }
}

/// `gentle-shell setup` (non-interactive: stdin is closed); done once the
/// launcher recorded it.
pub fn run_setup(log: &Log, words: &Words) -> Result<(), String> {
    let spec = pi_rpc::resolve_backend(&user_home()).map_err(|e| format!("{e:#}"))?;
    log(words.setup_running.clone());
    run_logged(
        spec.launcher_command(["setup"]),
        "gentle-shell setup",
        log,
        words,
    )?;
    refresh_paths();
    match check_setup(&launcher(), words) {
        (Status::Ok(_), _) => Ok(()),
        (Status::Missing(why) | Status::Outdated(why) | Status::Failed(why), _) => {
            Err(format!("{} {why}", words.setup_not_recorded))
        }
    }
}

// ── Claude bridge ──────────────────────────────────────────────────────────

pub const BRIDGE: &str = "pi-claude-bridge";

/// The bridge's version when it is listed and installed in the home;
/// `Some(None)` when listed but its package is missing.
pub fn bridge_version(agent: &Path) -> Option<Option<String>> {
    if !lists_package(agent, BRIDGE) {
        return None;
    }
    let package = agent
        .join("npm")
        .join("node_modules")
        .join(BRIDGE)
        .join("package.json");
    Some(read_json(&package).map(|p| p["version"].as_str().unwrap_or("?").to_string()))
}

/// `claude auth status` → signed in?; `None` when Claude Code isn't installed
/// or doesn't answer.
pub fn claude_signed_in(claude: &Path) -> Option<bool> {
    let (_, out) = capture(claude, &["auth", "status"])?;
    let value: Value = serde_json::from_str(out.trim()).ok()?;
    Some(value["loggedIn"] == true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct BrokenLauncher {
        dir: PathBuf,
        path: PathBuf,
    }

    impl BrokenLauncher {
        fn new() -> Self {
            Self::failing_with(
                "no active Gentle Shell version; run the Gentle Shell installer again.",
            )
        }

        /// A launcher whose `--version` prints `gentle-shell: <error>` and fails.
        fn failing_with(error: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("gs-failed-launcher-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(if cfg!(windows) {
                "gentle-shell.cmd"
            } else {
                "gentle-shell"
            });
            let script = if cfg!(windows) {
                format!(
                    "@echo off\r\nrem gentle-shell bundled launcher (generated; do not edit)\r\necho gentle-shell: {error} 1>&2\r\nexit /b 1\r\n"
                )
            } else {
                format!(
                    "#!/bin/sh\n# gentle-shell bundled launcher (generated; do not edit)\necho 'gentle-shell: {error}' >&2\nexit 1\n"
                )
            };
            std::fs::write(&path, script).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Self { dir, path }
        }

        fn launcher(&self) -> Launcher {
            Launcher {
                spec: pi_rpc::LaunchSpec {
                    program: self.path.clone(),
                    args: Vec::new(),
                    cwd: self.dir.clone(),
                    env: Vec::new(),
                    launcher: self.path.clone(),
                    bundled: None,
                },
                version: None,
            }
        }

        /// The same broken launcher, as the Gentle Shell shipped in the app.
        fn embedded(&self) -> Launcher {
            let mut launcher = self.launcher();
            launcher.spec.bundled = Some(pi_rpc::BundledInstall {
                node: self.path.clone(),
                package: self.dir.clone(),
                managed: false,
                embedded: true,
            });
            launcher
        }
    }

    impl Drop for BrokenLauncher {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn failed_launcher_status_shows_the_real_error() {
        let broken = BrokenLauncher::new();
        assert_eq!(
            check_gentle_shell(&Ok(broken.launcher()), &Words::english()),
            (
                Status::Failed(format!(
                    "gentle-shell: no active Gentle Shell version; run the Gentle Shell installer again. ({})",
                    broken.path.display()
                )),
                Fix::Auto
            )
        );
    }

    #[test]
    fn retry_of_a_broken_bundled_launcher_refuses_npm_and_preserves_profiles() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let broken = BrokenLauncher::new();
        let profiles = broken.dir.join("profiles.json");
        std::fs::write(&profiles, "existing profiles").unwrap();
        let log_count = AtomicUsize::new(0);
        let log = |_: String| {
            log_count.fetch_add(1, Ordering::Relaxed);
        };
        assert_eq!(
            install_found(Some(broken.launcher()), &log, &Words::english()),
            Err(format!(
                "gentle-shell: no active Gentle Shell version; run the Gentle Shell installer again. ({})\nNo second gentle-pi copy was installed.",
                broken.path.display()
            ))
        );
        assert_eq!(log_count.load(Ordering::Relaxed), 0);
        assert_eq!(std::fs::read(&profiles).unwrap(), b"existing profiles");
    }

    /// S14: a broken Gentle Shell shipped in the app is the app's to repair:
    /// its rows and an install say so, with no unattended fix, no npm copy
    /// and no word of the Gentle Shell installer.
    #[test]
    fn a_broken_embedded_shell_asks_to_reinstall_or_update_the_app() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let broken = BrokenLauncher::failing_with("cannot find gentle-shell.mjs");
        let words = Words::english();
        let expected = format!(
            "The Gentle Shell that comes with the app isn't working; reinstall or update the app: gentle-shell: cannot find gentle-shell.mjs ({})",
            broken.path.display()
        );
        assert_eq!(
            check_setup(&Ok(broken.embedded()), &words),
            (Status::Failed(expected.clone()), Fix::None)
        );
        assert_eq!(
            check_gentle_shell(&Ok(broken.embedded()), &words),
            (Status::Failed(expected.clone()), Fix::None)
        );
        let log_count = AtomicUsize::new(0);
        let log = |_: String| {
            log_count.fetch_add(1, Ordering::Relaxed);
        };
        let result = install_found(Some(broken.embedded()), &log, &words);
        assert_eq!(result, Err(expected));
        assert!(!result.unwrap_err().contains("installer"));
        assert_eq!(log_count.load(Ordering::Relaxed), 0);
    }

    /// S14: a working Gentle Shell shipped in the app is never upgraded or
    /// reinstalled by Setup, however old it reports itself.
    #[test]
    fn a_working_embedded_shell_is_updated_with_the_app() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let words = Words::english();
        let launcher = || Launcher {
            spec: crate::features::setup::tests::test_spec(true),
            version: parse_launcher_version("gentle-shell 4.7.0\npi 1.5.2\n"),
        };
        assert!(matches!(
            check_gentle_shell(&Ok(launcher()), &words),
            (Status::Outdated(_), Fix::None)
        ));
        let log_count = AtomicUsize::new(0);
        let log = |_: String| {
            log_count.fetch_add(1, Ordering::Relaxed);
        };
        let refusal = Err("This Gentle Shell comes with the app; update the app instead.".into());
        assert_eq!(install_found(Some(launcher()), &log, &words), refusal);
        assert_eq!(
            upgrade_gentle_shell(&launcher().spec, &log, &words),
            refusal
        );
        assert_eq!(log_count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn working_launcher_keeps_its_existing_status() {
        let spec = pi_rpc::LaunchSpec {
            program: PathBuf::from("nonexistent-gentle-shell"),
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: PathBuf::from("nonexistent-gentle-shell"),
            bundled: None,
        };
        let version = parse_launcher_version("gentle-shell 4.8.0\npi 1.5.2\n").unwrap();
        assert_eq!(
            check_gentle_shell(
                &Ok(Launcher {
                    spec,
                    version: Some(version)
                }),
                &Words::english()
            ),
            (
                Status::Ok("gentle-shell 4.8.0 · pi 1.5.2".into()),
                Fix::None
            )
        );
    }

    #[test]
    fn installation_keeps_npm_fallback_and_upgrade_threshold() {
        use gentle_core::setup::InstallAction;
        let words = Words::english();

        assert_eq!(installation_action(None, &words), Ok(InstallAction::Npm));
        let broken = BrokenLauncher::new();
        let path = broken.dir.join("npm.cmd");
        std::fs::write(&path, "@node gentle-shell.mjs %*\r\n").unwrap();
        let mut launcher = Launcher {
            spec: pi_rpc::LaunchSpec {
                program: path.clone(),
                args: Vec::new(),
                cwd: std::env::temp_dir(),
                env: Vec::new(),
                launcher: path,
                bundled: None,
            },
            version: None,
        };
        assert_eq!(
            installation_action(Some(&launcher), &words),
            Ok(InstallAction::Npm)
        );
        for (version, expected) in [
            ("4.0.9", InstallAction::Npm),
            ("dev", InstallAction::Npm),
            ("4.1.0", InstallAction::Upgrade),
            ("4.8.0", InstallAction::Upgrade),
        ] {
            launcher.version = parse_launcher_version(&format!("gentle-shell {version}\n"));
            assert_eq!(
                installation_action(Some(&launcher), &words),
                Ok(expected),
                "{version}"
            );
        }
    }

    #[test]
    fn reads_launcher_versions() {
        let v = parse_launcher_version(
            "gentle-shell 4.6.0\npi 1.5.0\nhome isolated /Users/me/.gentle-shell/agent\n",
        )
        .unwrap();
        assert_eq!(v.gentle_shell, "4.6.0");
        assert_eq!(v.pi.as_deref(), Some("1.5.0"));
        assert_eq!(v.home_mode.as_deref(), Some("isolated"));
        assert_eq!(
            v.home_dir,
            Some(PathBuf::from("/Users/me/.gentle-shell/agent"))
        );
        let none = parse_launcher_version("gentle-shell 4.6.0\npi not found\n").unwrap();
        assert_eq!(none.pi, None);
        assert_eq!(parse_launcher_version(""), None);
    }

    #[test]
    fn flags_a_gentle_shell_without_gentle_desktop() {
        let words = Words::english();
        let status = |text: &str| launcher_status(&parse_launcher_version(text).unwrap(), &words);
        // Issue #62: a main build from before Gentle Desktop chats, but
        // every tab warns; the setup screen must say so too.
        assert_eq!(
            status("gentle-shell 4.7.0-main.ce3ae68fd64e\npi 1.5.2\n"),
            (
                Status::Outdated(
                    "gentle-shell 4.7.0-main.ce3ae68fd64e — needs 4.8.0 or newer for Gentle Desktop"
                        .into()
                ),
                Fix::Auto
            )
        );
        for ready in ["4.8.0", "4.8.0-main.3dc902975591", "4.10.2"] {
            assert!(
                matches!(
                    status(&format!("gentle-shell {ready}\npi 1.5.2\n")),
                    (Status::Ok(_), Fix::None)
                ),
                "{ready}"
            );
        }
        // A version that doesn't parse is not called outdated; Pi still is.
        assert!(matches!(
            status("gentle-shell dev\npi 1.5.2\n"),
            (Status::Ok(_), _)
        ));
        assert!(matches!(
            status("gentle-shell 4.8.0\npi 1.1.0\n"),
            (Status::Outdated(why), _) if why.starts_with("pi 1.1.0")
        ));
    }

    /// A user who had Gentle Shell set up and moves to the embedded one
    /// (its home migrated from the old one) isn't sent back to onboarding:
    /// the record names the old install's gentle-pi, or (a `--link` home)
    /// there is none, and the launcher brings it up to date when the first
    /// agent starts. A home nobody set up still holds onboarding up.
    #[test]
    fn a_migrated_embedded_home_does_not_reopen_onboarding() {
        let words = Words::english();
        let migrated =
            json!({"provisioned":{"/n":{"gentleAi":"1.30.0","gentlePi":"5.0.0","at":"x"}}});
        let marker = marker_state(&migrated, "/n", Some("1.30.0"), "5.1.0");
        let (status, fix) = marker_row(
            embedded_marker(marker, true),
            Some("1.30.0"),
            "5.1.0",
            &words,
        );
        assert!(matches!(status, Status::Outdated(_)), "{status:?}");
        assert_eq!(fix, Fix::Auto);
        assert_eq!(setup_need(true, &status), Need::Recommended);

        // The old home was `--link`: no record came along.
        let marker = marker_state(&json!({}), "/n", Some("1.30.0"), "5.1.0");
        assert_eq!(marker, Marker::Missing);
        let (status, fix) = marker_row(
            embedded_marker(marker.clone(), true),
            Some("1.30.0"),
            "5.1.0",
            &words,
        );
        assert!(matches!(status, Status::Outdated(_)), "{status:?}");
        assert_eq!(fix, Fix::Auto);
        assert_eq!(setup_need(true, &status), Need::Recommended);

        // A new user's embedded home, never set up: still required.
        let (status, fix) = marker_row(
            embedded_marker(marker, false),
            Some("1.30.0"),
            "5.1.0",
            &words,
        );
        assert!(matches!(status, Status::Missing(_)), "{status:?}");
        assert_eq!(fix, Fix::Auto);
        assert_eq!(setup_need(true, &status), Need::Required);
    }

    /// Without the embedded Shell, an outdated setup still holds onboarding
    /// up, as before.
    #[test]
    fn an_outdated_setup_of_an_installed_shell_stays_required() {
        let words = Words::english();
        let config =
            json!({"provisioned":{"/h":{"gentleAi":"1.30.0","gentlePi":"5.0.0","at":"x"}}});
        let marker = marker_state(&config, "/h", Some("1.30.0"), "5.1.0");
        let (status, fix) = marker_row(marker, Some("1.30.0"), "5.1.0", &words);
        assert!(matches!(status, Status::Outdated(_)), "{status:?}");
        assert_eq!(fix, Fix::Auto);
        assert_eq!(setup_need(false, &status), Need::Required);
        assert_eq!(
            setup_need(false, &Status::Missing("x".into())),
            Need::Required
        );
        // A home that was set up isn't reported as never set up.
        assert_eq!(
            embedded_marker(Marker::Match { at: "x".into() }, true),
            Marker::Match { at: "x".into() }
        );
    }

    #[test]
    fn matches_the_provisioned_marker() {
        let config = json!({"provisioned": {"/h": {"gentleAi": "4.3.1", "gentlePi": "4.6.0", "at": "2026-11-06T17:08:31.806Z"}}});
        assert_eq!(
            marker_state(&config, "/h", Some("4.3.1"), "4.6.0"),
            Marker::Match {
                at: "2026-11-06T17:08:31.806Z".into()
            }
        );
        assert_eq!(
            marker_state(&config, "/h", Some("4.3.1"), "4.7.0"),
            Marker::StaleGentlePi {
                recorded: Some("4.6.0".into())
            }
        );
        assert_eq!(
            marker_state(&config, "/h", Some("4.4.0"), "4.6.0"),
            Marker::StalePin {
                recorded: "4.3.1".into()
            }
        );
        assert_eq!(
            marker_state(&config, "/other", Some("4.3.1"), "4.6.0"),
            Marker::Missing
        );
        assert_eq!(
            marker_state(&Value::Null, "/h", Some("4.3.1"), "4.6.0"),
            Marker::Missing
        );
        let old = json!({"provisioned": {"/h": {"gentleAi": "4.3.1", "at": "x"}}});
        assert_eq!(
            marker_state(&old, "/h", Some("4.3.1"), "4.6.0"),
            Marker::StaleGentlePi { recorded: None }
        );
        assert!(matches!(
            marker_state(&config, "/h", None, "4.6.0"),
            Marker::Match { .. }
        ));
    }

    #[test]
    fn reads_the_installer_pin() {
        assert_eq!(
            installer_pin("// x\nexport const INSTALLER_VERSION = \"4.3.1\";\n").as_deref(),
            Some("4.3.1")
        );
        assert_eq!(installer_pin("const OTHER = '1';"), None);
    }

    #[test]
    fn decides_the_npm_prefix() {
        let user = Path::new("/data/toolchain/npm-global");
        let managed = Path::new("/data/toolchain/node");
        // The managed Node's own prefix is always used, without probing.
        assert_eq!(
            choose_prefix(
                &managed.join("bin/npm"),
                Some(managed),
                || panic!("not probed"),
                user
            ),
            None
        );
        assert_eq!(
            choose_prefix(
                Path::new("/opt/homebrew/bin/npm"),
                Some(managed),
                || true,
                user
            ),
            None
        );
        assert_eq!(
            choose_prefix(Path::new("/usr/bin/npm"), Some(managed), || false, user),
            Some(user.to_path_buf())
        );
    }
}
