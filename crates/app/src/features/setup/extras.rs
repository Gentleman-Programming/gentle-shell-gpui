//! Node, Go, Git, Engram, the provider and the Claude Code sign-in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gentle_core::backend::Backend;
use gentle_core::engram::{self, ServerHealth, ServerUpdate};
use serde_json::Value;

use super::gentle::bridge_version;
use super::probe::{
    Answer, FIRST_RUN, ask, go_version, os_release_value, output_of, parse_version, run_logged,
    show_version,
};
use super::{
    EngramUpgrade, Fix, Log, MIN_ENGRAM, MIN_GO, MIN_NODE, Status, Words, fetch, refresh_paths,
};

// ── Node.js ────────────────────────────────────────────────────────────────

/// Node.js and the npm beside it, each given `deadline` to answer.
pub fn check_node(deadline: Duration, words: &Words) -> (Status, Fix) {
    let fix =
        if fetch::node_asset("v22.0.0", std::env::consts::OS, std::env::consts::ARCH).is_some() {
            Fix::Auto
        } else {
            Fix::None
        };
    let Some(node) = pi_rpc::find_program("node") else {
        return (Status::Missing(words.node_missing.clone()), fix);
    };
    match node_status(
        &node,
        pi_rpc::find_program("npm").as_deref(),
        deadline,
        words,
    ) {
        Ok(found) => (Status::Ok(found), Fix::None),
        Err(status) => (status, fix),
    }
}

/// What `node` and `npm` (`None`: not on the PATH) answer: one that is
/// there but too slow says so, rather than passing for missing.
fn node_status(
    node: &Path,
    npm: Option<&Path>,
    deadline: Duration,
    words: &Words,
) -> Result<String, Status> {
    let text = match ask(node, &["--version"], deadline) {
        Answer::Exited(true, text) => text,
        Answer::Late => {
            return Err(Status::Failed(format!(
                "{} {} {deadline:?}",
                node.display(),
                words.didnt_answer
            )));
        }
        Answer::Exited(false, _) | Answer::NotStarted => {
            return Err(Status::Failed(format!(
                "{} {}",
                node.display(),
                words.no_run
            )));
        }
    };
    let text = text.trim();
    let Some(version) = parse_version(text) else {
        return Err(Status::Failed(format!(
            "{} {text}",
            words.node_unexpected_version
        )));
    };
    if version < MIN_NODE {
        return Err(Status::Outdated(format!(
            "Node {} — {} {} {}",
            show_version(version),
            words.needs,
            show_version(MIN_NODE),
            words.or_newer
        )));
    }
    let node = format!("Node {}", show_version(version));
    let Some(npm) = npm else {
        return Err(Status::Missing(format!(
            "{node} {}",
            words.found_but_no_npm
        )));
    };
    match ask(npm, &["--version"], deadline) {
        Answer::Exited(true, text) => Ok(format!("{node} · npm {}", text.trim())),
        Answer::Late => Err(Status::Failed(format!(
            "{node} {} {deadline:?}",
            words.node_npm_no_answer
        ))),
        Answer::Exited(false, _) | Answer::NotStarted => Err(Status::Failed(format!(
            "{node} {} {} {}",
            words.found_but,
            npm.display(),
            words.no_run
        ))),
    }
}

/// After installing Node.js: node and npm answer. Their first run gets
/// `FIRST_RUN`, so a slow one doesn't fail the install, and the look that
/// follows finds them warm.
pub fn verify_node(log: &Log, words: &Words) -> Result<(), String> {
    refresh_paths();
    log(words.node_checking.clone());
    match check_node(FIRST_RUN, words) {
        (Status::Ok(found), _) => {
            log(format!("{found}."));
            Ok(())
        }
        (Status::Missing(why) | Status::Outdated(why) | Status::Failed(why), _) => {
            Err(format!("{} {why}", words.node_installed_but))
        }
    }
}

// ── winget (Windows) ───────────────────────────────────────────────────────

fn winget() -> Option<PathBuf> {
    pi_rpc::find_program("winget")
}

/// A per-machine package via winget; Windows may show its own UAC prompt.
fn winget_install(id: &str, what: &str, log: &Log, words: &Words) -> Result<(), String> {
    let winget = winget().ok_or_else(|| words.winget_missing.clone())?;
    let mut command = pi_rpc::command(winget);
    command.args([
        "install",
        "--id",
        id,
        "-e",
        "--silent",
        "--accept-source-agreements",
        "--accept-package-agreements",
    ]);
    log(format!(
        "{} {what} {}",
        words.winget_installing_prefix, words.winget_installing_suffix
    ));
    run_logged(command, "winget install", log, words)
}

/// Install folders of tools a winget install puts on the machine PATH, which
/// this already-running app doesn't see: `(program, dir)`.
#[cfg(windows)]
pub fn windows_fallback_dirs() -> Vec<(&'static str, PathBuf)> {
    let env = |key: &str| std::env::var_os(key).map(PathBuf::from);
    let program_files = env("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let mut dirs = vec![
        ("go", program_files.join("Go").join("bin")),
        ("git", program_files.join("Git").join("cmd")),
        ("node", program_files.join("nodejs")),
    ];
    if let Some(local) = env("LOCALAPPDATA") {
        dirs.push(("git", local.join("Programs").join("Git").join("cmd")));
    }
    if let Some(roaming) = env("APPDATA") {
        dirs.push(("gentle-shell", roaming.join("npm")));
    }
    dirs
}

// ── Go (Windows) ───────────────────────────────────────────────────────────

fn go_fix() -> Fix {
    if winget().is_some() {
        Fix::Auto
    } else {
        Fix::Terminal("start https://go.dev/dl/".into())
    }
}

pub fn check_go(words: &Words) -> (Status, Fix) {
    let Some(go) = pi_rpc::find_program("go") else {
        return (Status::Missing(words.go_missing.clone()), go_fix());
    };
    match output_of(&go, &["version"]).as_deref().and_then(go_version) {
        Some(v) if v >= MIN_GO => (Status::Ok(format!("Go {}", show_version(v))), Fix::None),
        Some(v) => (
            Status::Outdated(format!(
                "Go {} — {} {} {}",
                show_version(v),
                words.needs,
                show_version(MIN_GO),
                words.or_newer
            )),
            go_fix(),
        ),
        None => (
            Status::Failed(format!("{} {}", go.display(), words.no_run)),
            go_fix(),
        ),
    }
}

pub fn install_go(log: &Log, words: &Words) -> Result<(), String> {
    let result = winget_install("GoLang.Go", "Go", log, words);
    refresh_paths();
    // winget exits non-zero when it's already installed; the probe decides.
    match check_go(words) {
        (Status::Ok(_), _) => Ok(()),
        _ => result.and(Err(words.go_installed_but.clone())),
    }
}

// ── Git ────────────────────────────────────────────────────────────────────

/// The distro's package manager command for `package`.
pub fn linux_install_command(
    package: &str,
    os_release: &str,
    has: impl Fn(&str) -> bool,
) -> String {
    let ids: Vec<String> = ["ID", "ID_LIKE"]
        .iter()
        .filter_map(|key| os_release_value(os_release, key))
        .flat_map(|v| v.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .collect();
    let is = |names: &[&str]| ids.iter().any(|id| names.contains(&id.as_str()));
    let manager = if is(&["debian", "ubuntu"]) {
        "apt"
    } else if is(&["fedora", "rhel", "centos"]) {
        "dnf"
    } else if is(&["arch"]) {
        "pacman"
    } else if is(&["suse", "opensuse"]) {
        "zypper"
    } else if is(&["alpine"]) {
        "apk"
    } else {
        ["apt", "dnf", "pacman", "zypper", "apk"]
            .into_iter()
            .find(|m| has(m))
            .unwrap_or("apt")
    };
    match manager {
        "pacman" => format!("sudo pacman -S {package}"),
        "apk" => format!("sudo apk add {package}"),
        other => format!("sudo {other} install {package}"),
    }
}

fn git_fix() -> Fix {
    match std::env::consts::OS {
        "windows" if winget().is_some() => Fix::Auto,
        "windows" => Fix::Terminal("start https://git-scm.com/download/win".into()),
        "macos" => Fix::Terminal("xcode-select --install".into()),
        _ => {
            let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            Fix::Terminal(linux_install_command("git", &release, |m| {
                pi_rpc::find_program(m).is_some()
            }))
        }
    }
}

pub fn check_git(words: &Words) -> (Status, Fix) {
    let mut git = pi_rpc::find_program("git");
    // macOS's /usr/bin/git is a stub that pops the Command Line Tools
    // installer until they are installed.
    if cfg!(target_os = "macos")
        && git.as_deref() == Some(Path::new("/usr/bin/git"))
        && output_of(Path::new("/usr/bin/xcode-select"), &["-p"]).is_none()
    {
        git = None;
    }
    match git.and_then(|git| output_of(&git, &["--version"])) {
        Some(text) => (
            Status::Ok(format!(
                "Git {}",
                text.trim_start_matches("git version ").trim()
            )),
            Fix::None,
        ),
        None => (Status::Missing(words.git_missing.clone()), git_fix()),
    }
}

pub fn install_git(log: &Log, words: &Words) -> Result<(), String> {
    if !cfg!(windows) {
        return match git_fix() {
            Fix::Terminal(command) => Err(format!("{} `{command}`.", words.git_needs_password)),
            _ => Err(words.git_package_manager.clone()),
        };
    }
    let result = winget_install("Git.Git", "Git", log, words);
    refresh_paths();
    match check_git(words) {
        (Status::Ok(_), _) => Ok(()),
        _ => result.and(Err(words.git_installed_but.clone())),
    }
}

// ── Engram ─────────────────────────────────────────────────────────────────

fn engram_bin() -> Option<PathBuf> {
    std::env::var_os("ENGRAM_BIN")
        .filter(|b| !b.is_empty())
        .map(PathBuf::from)
}

fn engram() -> Option<PathBuf> {
    engram_bin()
        .or_else(|| pi_rpc::LaunchOptions::current().user_engram())
        .or_else(|| pi_rpc::find_program("engram"))
}

/// Why an `ENGRAM_BIN` override can't run: nothing it names can be executed.
/// Resolved the way the override is run, not as a path on disk, so a bare name
/// on the PATH and a Windows path without `.exe` still pass. Installing doesn't
/// help (the override still wins), and Gentle Shell reads it too, so it's
/// reported rather than skipped.
fn stale_engram_bin(bin: &Path, words: &Words) -> Option<String> {
    pi_rpc::find_program(&bin.to_string_lossy())
        .is_none()
        .then(|| {
            format!(
                "{} {}{}",
                words.engram_bad_bin_prefix,
                bin.display(),
                words.engram_bad_bin_suffix
            )
        })
}

/// `stale_engram_bin` for the current environment. Only for Engram on this
/// computer: the path is read here, so it is checked here. When agents run
/// in a backend, `remote` looks for Engram there and never gets this far.
fn engram_bin_problem(words: &Words) -> Option<String> {
    engram_bin().and_then(|bin| stale_engram_bin(&bin, words))
}

pub fn check_engram(words: &Words) -> (Status, Fix) {
    if let Some(why) = engram_bin_problem(words) {
        return (Status::Failed(why), Fix::None);
    }
    match engram().and_then(|e| output_of(&e, &["version"])) {
        Some(text) => engram_status(&text, words),
        None => (Status::Missing(words.not_installed.clone()), Fix::Auto),
    }
}

/// From `engram version` (`engram 1.18.0`, then an update notice). A version
/// it can't read stays OK, as before.
pub(super) fn engram_status(text: &str, words: &Words) -> (Status, Fix) {
    let line = text.lines().next().unwrap_or(&words.installed).trim();
    match line.split_whitespace().last().and_then(parse_version) {
        Some(version) if version < MIN_ENGRAM => (
            Status::Outdated(format!(
                "Engram {} — {} {} {}",
                show_version(version),
                words.needs,
                show_version(MIN_ENGRAM),
                words.or_newer
            )),
            Fix::Auto,
        ),
        _ => (Status::Ok(line.to_string()), Fix::None),
    }
}

fn brew() -> Option<PathBuf> {
    pi_rpc::find_program("brew").or_else(|| {
        [
            "/opt/homebrew/bin/brew",
            "/usr/local/bin/brew",
            "/home/linuxbrew/.linuxbrew/bin/brew",
        ]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
    })
}

/// Homebrew's tap when Homebrew is there, else the GitHub release binary;
/// in the backend agents run in, when there is one.
pub fn install_engram(log: &Log, words: &Words) -> Result<Option<String>, String> {
    if let Some(choice) = super::remote::backend() {
        return super::remote::install_engram(&choice, log, words).map(|_| None);
    }
    if let Some(why) = engram_bin_problem(words) {
        return Err(why);
    }
    // An Engram that is there but too old is updated where it is, never
    // shadowed by a second copy.
    if engram().is_some() {
        return upgrade_engram(log, words).map(|upgrade| upgrade.restart_warning);
    }
    if !cfg!(windows)
        && let Some(brew) = brew()
    {
        // Newer Homebrew wants third-party taps trusted; older ones lack the command.
        let _ = output_of(&brew, &["trust", "gentleman-programming/tap"]);
        let mut command = pi_rpc::command(&brew);
        command.args(["install", "gentleman-programming/tap/engram"]);
        log(words.engram_brew_installing.clone());
        match run_logged(command, "brew install", log, words) {
            Ok(()) => return Ok(None),
            Err(e) => log(format!("{e} {}", words.engram_downloading_release)),
        }
    }
    fetch::install_engram_release(log, words)?;
    refresh_paths();
    match check_engram(words) {
        (Status::Ok(_), _) => Ok(None),
        // An `ENGRAM_BIN` or an older install earlier on the PATH still wins.
        (Status::Outdated(why), _) => Err(format!("{} {why}", words.engram_other_runs)),
        _ => Err(words.engram_installed_but_no_run.clone()),
    }
}

/// Each backend's `engram version` (`None` for this computer), kept once
/// found and for a moment when missing: in WSL every ask starts a process
/// there.
/// [`forget_engram_version`] asks again.
static ENGRAM_VERSIONS: LazyLock<Mutex<VersionCache<Option<Backend>>>> =
    LazyLock::new(Mutex::default);

/// How long a failed `engram version` is kept before asking again: long
/// enough that callers don't start a process (a `wsl.exe` in WSL) each, short
/// enough that a hiccup or an install from outside the app shows soon.
const ENGRAM_MISS_KEPT: Duration = Duration::from_secs(60);

/// Versions found per key, kept until [`VersionCache::forget`]; a check
/// that found none (Engram missing, or a WSL hiccup) is kept only
/// [`ENGRAM_MISS_KEPT`]. A result is kept only when no forget came after its
/// check started.
#[derive(Default)]
struct VersionCache<K> {
    versions: HashMap<K, String>,
    /// When each key's last check found no version.
    misses: HashMap<K, Instant>,
    /// Bumped by every [`VersionCache::forget`].
    generation: u64,
}

impl<K: std::hash::Hash + Eq> VersionCache<K> {
    /// `Some(found)` when kept at `now` (`Some(None)`: a recent miss), `None`
    /// when it has to be asked.
    fn known(&self, key: &K, now: Instant) -> Option<Option<String>> {
        if let Some(version) = self.versions.get(key) {
            return Some(Some(version.clone()));
        }
        self.misses
            .get(key)
            .filter(|at| now.saturating_duration_since(**at) < ENGRAM_MISS_KEPT)
            .map(|_| None)
    }

    /// Taken when a check starts, given back to [`VersionCache::found`].
    fn generation(&self) -> u64 {
        self.generation
    }

    fn found(&mut self, key: K, asked_at: u64, version: Option<String>, now: Instant) {
        if asked_at != self.generation {
            return;
        }
        match version {
            Some(version) => {
                self.misses.remove(&key);
                self.versions.insert(key, version);
            }
            None => {
                self.misses.insert(key, now);
            }
        }
    }

    fn forget(&mut self) {
        self.versions.clear();
        self.misses.clear();
        self.generation += 1;
    }
}

/// The version `engram version` reports, as `X.Y.Z` (where agents run).
/// Cached per backend.
pub fn engram_version() -> Option<String> {
    let choice = super::remote::backend();
    let asked_at = {
        let versions = ENGRAM_VERSIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = versions.known(&choice, Instant::now()) {
            return known;
        }
        versions.generation()
    };
    let text = match &choice {
        Some(choice) => super::remote::engram_version_text(choice),
        None => engram().and_then(|e| output_of(&e, &["version"])),
    };
    let version = text.as_deref().and_then(engram_version_of);
    ENGRAM_VERSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .found(choice, asked_at, version.clone(), Instant::now());
    version
}

/// Ask `engram version` again next time: Engram was installed or updated,
/// or Configuration was opened or refreshed. A check in flight now isn't
/// kept.
pub fn forget_engram_version() {
    ENGRAM_VERSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .forget();
}

pub(super) fn engram_version_of(text: &str) -> Option<String> {
    let word = text.lines().next()?.split_whitespace().last()?;
    let version = word.strip_prefix('v').unwrap_or(word);
    gentle_core::version::stable_parts(version).map(|_| version.to_string())
}

/// The real path of an existing Engram binary: `ENGRAM_BIN` may be a bare
/// name or a Windows path without `.exe`, resolved the way it is run. Check
/// the stem (ASCII case-insensitive), native executable magic and Go module
/// marker before asking the candidate for its version.
fn upgrade_target(
    path: Option<PathBuf>,
    words: &Words,
) -> Result<(PathBuf, fetch::UpgradeTarget), String> {
    let path = path.ok_or_else(|| words.engram_not_installed.clone())?;
    let invalid = || format!("{} Engram: {}", words.install_cant_replace, path.display());
    let resolved = pi_rpc::find_program(&path.to_string_lossy()).ok_or_else(invalid)?;
    let real = dunce::canonicalize(&resolved).map_err(|_| invalid())?;
    if gentle_core::engram::bundled_runtime_engram(&real) {
        return Err(words.engram_managed_by_shell.clone());
    }
    if real
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_none_or(|stem| !stem.eq_ignore_ascii_case("engram"))
    {
        return Err(invalid());
    }
    let target = fetch::UpgradeTarget::capture(real).map_err(|_| invalid())?;
    (gentle_core::engram::is_engram_binary(&target.bytes) && version_at(&target.path).is_some())
        .then_some((resolved, target))
        .ok_or_else(invalid)
}

// Only the external calls are substituted in the isolated update tests.
#[cfg(not(test))]
use super::{fetch::download_engram, probe::output_of as engram_output};
#[cfg(test)]
use tests::{download_engram, engram_output};

fn version_at(path: &Path) -> Option<String> {
    engram_version_of(&engram_output(path, &["version"])?)
}

fn backend_engram_upgrade(
    installed: Result<String, String>,
    words: &Words,
) -> Result<EngramUpgrade, String> {
    let version = installed?;
    Ok(EngramUpgrade {
        restart_warning: Some(words.engram_server_unknown.replace("{version}", &version)),
        version,
    })
}

/// Backends keep their own installer. Only a local update replaces the
/// active binary or uses Homebrew, and checks the server afterwards.
pub fn upgrade_engram(log: &Log, words: &Words) -> Result<EngramUpgrade, String> {
    if let Some(choice) = super::remote::backend() {
        let installed = super::remote::install_engram(&choice, log, words);
        return backend_engram_upgrade(installed, words);
    }
    if let Some(why) = engram_bin_problem(words) {
        return Err(why);
    }
    let (active, approved) = upgrade_target(engram(), words)?;
    let target = &approved.path;
    // Homebrew's copy is only ever updated by `brew`, never replaced in place.
    let version = if !cfg!(windows) && gentle_core::engram::homebrew_cellar(target) {
        let brew =
            brew().ok_or_else(|| format!("{} {}", words.engram_brew_missing, target.display()))?;
        let _ = output_of(&brew, &["trust", "gentleman-programming/tap"]);
        let mut command = pi_rpc::command(&brew);
        command.args(["upgrade", "gentleman-programming/tap/engram"]);
        log(words.engram_brew_updating.clone());
        run_logged(command, "brew upgrade", log, words)?;
        version_at(&active).ok_or_else(|| words.engram_updated_but_no_run.clone())?
    } else {
        let (_staging, found, version) =
            download_engram(std::env::consts::OS, std::env::consts::ARCH, log, words)?;
        fetch::upgrade_binary(&found, &approved, words, |path| {
            version_at(path).as_ref() == Some(&version)
        })?;
        log(format!(
            "Engram {version} {} {}.",
            words.installed_in,
            target.display()
        ));
        version
    };
    refresh_paths();
    let restart_warning = restart_engram_server(&active, &version, log, words);
    Ok(EngramUpgrade {
        version,
        restart_warning,
    })
}

/// How long the update waits for the local Engram `/health` answer.
const ENGRAM_HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// The Engram endpoint the Memory screen reads: `ENGRAM_URL`, else this
/// computer's `ENGRAM_PORT` (default 7437).
fn engram_base_url() -> String {
    let url = std::env::var("ENGRAM_URL").ok();
    let port = std::env::var("ENGRAM_PORT").ok();
    gentle_core::engram::base_url(url.as_deref(), port.as_deref())
}

/// The version and installation the Memory endpoint serves, without
/// credentials, redirects or a proxy. Recheck the same URL after restart.
fn engram_health_version(base: &str) -> Option<ServerHealth> {
    #[cfg(test)]
    if tests::isolated_update() {
        if let Ok(body) = std::fs::read_to_string(engram_bin()?.with_extension("health")) {
            return ServerHealth::from_json(&serde_json::from_str(&body).ok()?);
        }
        return ServerHealth::from_json(&serde_json::json!({
            "status": "ok", "service": "engram", "version": "3.6.2",
            "instance_id": tests::INSTANCE,
        }));
    }
    if base.split_once("://")?.1.split('/').next()?.contains('@') {
        return None; // URL userinfo can also produce an Authorization header.
    }
    let agent: ureq::Agent = crate::shared::http::config()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(ENGRAM_HEALTH_TIMEOUT))
        .build()
        .into();
    let mut response = agent.get(format!("{base}/health")).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.body_mut().read_to_string().ok()?;
    let json: Value = serde_json::from_str(&body).ok()?;
    ServerHealth::from_json(&json)
}

/// The binary is already installed. Return any remaining action separately
/// so neither Settings nor Setup loses it on a successful version check.
fn restart_engram_server(
    engram: &Path,
    installed: &str,
    log: &Log,
    words: &Words,
) -> Option<String> {
    let base = engram_base_url();
    let warning = |message: &str| Some(message.replace("{version}", installed));
    let Some(served) = engram_health_version(&base)
        .filter(|health| engram::server_version_parts(&health.version).is_some())
    else {
        return warning(&words.engram_server_unknown);
    };
    if !engram::server_version_older(&served.version, installed) {
        return None;
    }
    let health_port = engram::loopback_port(&base);
    let managed_port = health_port
        .and_then(|_| engram_output(engram, &["ps"]))
        .and_then(|ps| engram::managed_daemon_port(&ps));
    let local = managed_port.and_then(|_| engram_output(engram, &["instance-id"]));
    let local = local.as_deref();
    match engram::server_update(Some(&served), installed, managed_port, health_port, local) {
        ServerUpdate::Nothing => None,
        ServerUpdate::Report => warning(&words.engram_server_unmanaged),
        ServerUpdate::Restart { port } => {
            let mut command = pi_rpc::command(engram);
            command.args(["restart", "-p", &port.to_string()]);
            log(words.engram_restarting.replace("{version}", installed));
            if let Err(error) = run_logged(command, "engram restart", log, words) {
                log(error);
                return warning(&words.engram_restart_failed);
            }
            if engram_health_version(&base).is_some_and(|now| now.serves(installed, local)) {
                log(words.engram_server_serves.replace("{version}", installed));
                None
            } else {
                warning(&words.engram_restart_unverified)
            }
        }
    }
}

// ── Provider and Claude Code ───────────────────────────────────────────────

fn json_keys(path: &Path, field: Option<&str>) -> Vec<String> {
    let Some(value) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    let value = field.map_or(&value, |f| &value[f]);
    value
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

const ENV_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "XAI_API_KEY",
    "MISTRAL_API_KEY",
];

/// `claude_login`: Claude Code's sign-in, when the bridge can use it.
pub fn check_provider(agent: &Path, claude_login: Option<bool>, words: &Words) -> (Status, Fix) {
    let mut found = json_keys(&agent.join("auth.json"), None);
    found.extend(json_keys(&agent.join("models.json"), Some("providers")));
    if !found.is_empty() {
        return (
            Status::Ok(format!("{} {}", words.provider_signed_in, found.join(", "))),
            Fix::None,
        );
    }
    if let Some(key) = ENV_KEYS
        .iter()
        .find(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    {
        return (
            Status::Ok(format!("{key} {}", words.provider_key_set)),
            Fix::None,
        );
    }
    if bridge_version(agent).is_some_and(|v| v.is_some()) && claude_login == Some(true) {
        return (Status::Ok(words.provider_claude_sign_in.clone()), Fix::None);
    }
    (Status::Missing(words.provider_none.clone()), Fix::SignIn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write as _;

    #[test]
    fn engram_version_cache_keeps_versions_and_misses_briefly() {
        let now = Instant::now();
        let mut cache = VersionCache::<&str>::default();
        let asked_at = cache.generation();
        cache.found("wsl", asked_at, None, now);
        assert_eq!(
            cache.known(&"wsl", now + Duration::from_secs(1)),
            Some(None),
            "a miss is kept a moment, so callers don't start a process each"
        );
        assert_eq!(
            cache.known(&"wsl", now + ENGRAM_MISS_KEPT),
            None,
            "then a failed check (maybe a WSL hiccup) asks again"
        );
        let asked_at = cache.generation();
        cache.found("wsl", asked_at, Some("1.2.3".into()), now);
        assert_eq!(
            cache.known(&"wsl", now + ENGRAM_MISS_KEPT * 10),
            Some(Some("1.2.3".into())),
            "a found version is kept"
        );
    }

    #[test]
    fn engram_version_miss_started_before_forget_is_not_kept() {
        // A check that failed while Engram was being installed must not hide
        // the fresh install for ENGRAM_MISS_KEPT.
        let now = Instant::now();
        let mut cache = VersionCache::<&str>::default();
        let stale = cache.generation();
        cache.forget();
        cache.found("wsl", stale, None, now);
        assert_eq!(cache.known(&"wsl", now), None);
    }

    #[test]
    fn engram_version_forget_drops_a_kept_miss() {
        let now = Instant::now();
        let mut cache = VersionCache::<&str>::default();
        cache.found("wsl", cache.generation(), None, now);
        cache.forget();
        assert_eq!(cache.known(&"wsl", now), None);
    }

    #[test]
    fn engram_version_check_started_before_forget_is_not_kept() {
        let now = Instant::now();
        let mut cache = VersionCache::<&str>::default();
        let asked_at = cache.generation();
        cache.forget();
        cache.found("wsl", asked_at, Some("1.0.0".into()), now);
        assert_eq!(cache.known(&"wsl", now), None);
        let asked_at = cache.generation();
        cache.found("wsl", asked_at, Some("1.1.0".into()), now);
        assert_eq!(cache.known(&"wsl", now), Some(Some("1.1.0".into())));
    }

    #[test]
    fn linux_git_command_per_distro() {
        let none = |_: &str| false;
        assert_eq!(
            linux_install_command("git", "ID=ubuntu\nID_LIKE=debian\n", none),
            "sudo apt install git"
        );
        assert_eq!(
            linux_install_command(
                "git",
                "ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n",
                none
            ),
            "sudo dnf install git"
        );
        assert_eq!(
            linux_install_command("git", "ID=arch\n", none),
            "sudo pacman -S git"
        );
        assert_eq!(
            linux_install_command(
                "git",
                "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n",
                none
            ),
            "sudo zypper install git"
        );
        assert_eq!(
            linux_install_command("git", "ID=unknown\n", |m| m == "pacman"),
            "sudo pacman -S git"
        );
        assert_eq!(
            linux_install_command("git", "", none),
            "sudo apt install git"
        );
    }

    #[test]
    fn engram_older_than_three_is_outdated() {
        let words = Words::english();
        let status = |text: &str| engram_status(text, &words).0;
        assert_eq!(
            status("engram 1.18.0\nUpdate available: 1.18.0 -> 3.7.0\n"),
            Status::Outdated("Engram 1.18.0 — needs 3.0.0 or newer".into())
        );
        assert!(matches!(status("engram 2.9.9"), Status::Outdated(_)));
        assert_eq!(status("engram 3.0.0"), Status::Ok("engram 3.0.0".into()));
        assert_eq!(status("engram v3.7.0"), Status::Ok("engram v3.7.0".into()));
        assert_eq!(status("engram dev"), Status::Ok("engram dev".into()));
    }

    #[test]
    fn engram_version_reads_the_first_line() {
        let version = |text: &str| engram_version_of(text);
        assert_eq!(version("engram 3.6.2").as_deref(), Some("3.6.2"));
        assert_eq!(
            version("engram v3.6.2\nUpdate available: 3.6.2 -> 3.7.2").as_deref(),
            Some("3.6.2")
        );
        // A development build has no version to compare.
        assert_eq!(version("engram dev"), None);
    }

    const UPDATE_CHILD: &str = "GS_SETUP_ENGRAM_TEST";
    static PROBES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    const OLD: &str =
        "MZ...path\tgithub.com/Gentleman-Programming/engram/v3/cmd/engram\nengram 3.6.2";
    const NEW: &str =
        "MZ...path\tgithub.com/Gentleman-Programming/engram/v3/cmd/engram\nengram 3.7.2";
    pub(super) const INSTANCE: &str = "0123456789abcdef0123456789abcdef";
    const NOTICE: &str = "Engram 3.7.2 is installed. The server still runs an older version. We couldn't verify that it's safe to restart it automatically. Restart it manually.";

    pub(super) fn isolated_update() -> bool {
        std::env::var_os(UPDATE_CHILD).is_some()
    }

    pub(super) fn engram_output(path: &Path, args: &[&str]) -> Option<String> {
        assert!(isolated_update());
        PROBES.lock().unwrap().push(path.to_owned());
        match args {
            ["version"] => {
                let text = fs::read_to_string(path).ok()?;
                Some(text.lines().last()?.trim_start_matches("echo ").to_owned())
            }
            ["ps"] => fs::read_to_string(path.with_extension("ps")).ok(),
            ["instance-id"] => fs::read_to_string(path.with_extension("id")).ok(),
            _ => panic!("unexpected Engram command: {args:?}"),
        }
    }

    pub(super) fn download_engram(
        _os: &str,
        _arch: &str,
        _log: &Log,
        words: &Words,
    ) -> Result<(fetch::Staging, PathBuf, String), String> {
        assert!(isolated_update());
        let dir = super::super::toolchain_dir().unwrap();
        let staging = fetch::engram_download_staging(&dir, words)?;
        let found = staging.0.join("engram.exe");
        fs::write(&found, NEW).unwrap();
        Ok((staging, found, "3.7.2".into()))
    }

    // PATH, ENGRAM_BIN, the app data directory and pi-rpc's caches are process-wide.
    fn run_update_apart(test: &str, url: &str) {
        run_update_with(test, url, true, None);
    }

    fn run_update_with(test: &str, url: &str, explicit: bool, first: Option<&str>) {
        let dir = fetch::Staging(fetch::binary_staging(&std::env::temp_dir()).unwrap());
        let root = &dir.0;
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([test, "--exact", "--nocapture"])
            .current_dir(root)
            .env_clear()
            .env(UPDATE_CHILD, "1")
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("SHELL", root.join("no-shell"))
            .env("GENTLE_SHELL_GPUI_DATA_DIR", root)
            .env("PATH", root.join("other"))
            .env("PATHEXT", ".EXE")
            .env("ENGRAM_URL", url);
        if explicit {
            command.env("ENGRAM_BIN", root.join("engram.exe"));
        }
        if let Some(first) = first {
            // Do not merge the real Windows registry PATH into this fixture.
            command
                .env("SystemRoot", root)
                .env("GENTLE_SHELL_BIN", root.join("bin/gentle-shell.cmd"))
                .env(
                    "PATH",
                    std::env::join_paths([root.join(first), root.join("other")]).unwrap(),
                );
        }
        let output = command.output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn fixture(path: &Path, contents: &str) {
        let mut file = fs::File::create_new(path).unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(fs::Permissions::from_mode(0o755))
                .unwrap();
        }
    }

    fn engram_paths() -> (PathBuf, PathBuf) {
        let bin = super::super::toolchain_dir().unwrap().join("bin");
        let user = PathBuf::from(std::env::var_os("HOME").unwrap()).join("other");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir(&user).unwrap();
        let name = if cfg!(windows) {
            "engram.exe"
        } else {
            "engram"
        };
        let managed = bin.join(name);
        let external = user.join(name);
        fixture(&managed, OLD);
        pi_rpc::set_extra_path(vec![bin]);
        (managed, external)
    }

    fn assert_user_engram_wins(managed: &Path, external: &Path, first: &Path) {
        fixture(external, OLD);
        // The inherited PATH really resolves the old GPUI copy first.
        assert_eq!(
            pi_rpc::find_program_outside_app("engram").as_deref(),
            Some(first)
        );
        let spec = pi_rpc::resolve_backend(&std::env::current_dir().unwrap()).unwrap();
        assert!(
            spec.env
                .contains(&("ENGRAM_BIN".into(), external.as_os_str().to_owned()))
        );
        assert_eq!(engram().as_deref(), Some(external));
        let updated = super::super::upgrade_engram(&|_| {}, &Words::english()).unwrap();
        assert_eq!(updated.version, "3.7.2");
        assert_eq!(fs::read_to_string(external).unwrap(), NEW);
        assert_eq!(fs::read_to_string(managed).unwrap(), OLD);
    }

    #[test]
    fn launch_and_upgrade_prefer_user_engram_over_toolchain() {
        if !isolated_update() {
            return run_update_with(
                "features::setup::extras::tests::launch_and_upgrade_prefer_user_engram_over_toolchain",
                "http://127.0.0.1:7437",
                false,
                Some("toolchain/bin"),
            );
        }
        let (managed, external) = engram_paths();
        assert_eq!(engram().as_ref(), Some(&managed));
        assert_user_engram_wins(&managed, &external, &managed);
    }

    #[test]
    fn launch_and_upgrade_skip_an_alias_of_the_toolchain_engram() {
        let alias = if cfg!(windows) {
            "toolchain/BIN"
        } else {
            "link"
        };
        if !isolated_update() {
            return run_update_with(
                "features::setup::extras::tests::launch_and_upgrade_skip_an_alias_of_the_toolchain_engram",
                "http://127.0.0.1:7437",
                false,
                Some(alias),
            );
        }
        let (managed, external) = engram_paths();
        let alias = PathBuf::from(std::env::var_os("HOME").unwrap()).join(alias);
        #[cfg(unix)]
        std::os::unix::fs::symlink(managed.parent().unwrap(), &alias).unwrap();
        let first = alias.join(managed.file_name().unwrap());
        assert_eq!(fs::read_to_string(&first).unwrap(), OLD);
        assert_user_engram_wins(&managed, &external, &first);
    }

    #[test]
    fn launch_respects_explicit_engram_bin() {
        if !isolated_update() {
            return run_update_with(
                "features::setup::extras::tests::launch_respects_explicit_engram_bin",
                "http://127.0.0.1:7437",
                true,
                Some("toolchain/bin"),
            );
        }
        let (_, external) = engram_paths();
        fixture(&external, OLD);
        let explicit = engram_bin().unwrap();
        fixture(&explicit, OLD);
        assert_eq!(
            pi_rpc::LaunchOptions::current().user_engram(),
            Some(external)
        );
        let spec = pi_rpc::resolve_backend(&std::env::current_dir().unwrap()).unwrap();
        assert!(spec.bundled.is_none());
        assert!(!spec.env.iter().any(|(key, _)| key == "ENGRAM_BIN"));
        assert_eq!(engram(), Some(explicit));
    }

    #[test]
    fn bundled_launch_keeps_its_own_engram_policy() {
        if !isolated_update() {
            return run_update_with(
                "features::setup::extras::tests::bundled_launch_keeps_its_own_engram_policy",
                "http://127.0.0.1:7437",
                false,
                Some("toolchain/bin"),
            );
        }
        let (_, external) = engram_paths();
        fixture(&external, OLD);
        assert_eq!(
            pi_rpc::LaunchOptions::current().user_engram(),
            Some(external)
        );
        let root = std::env::current_dir().unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("runtime/node-24")).unwrap();
        fs::create_dir_all(root.join("current/node_modules/gentle-pi")).unwrap();
        fixture(&root.join("runtime/node-24/node.exe"), "node");
        fixture(
            &root.join("bin/gentle-shell.cmd"),
            "rem gentle-shell bundled launcher (generated; do not edit)\nruntime/node-24/node.exe",
        );
        let spec = pi_rpc::resolve_backend(&root).unwrap();
        assert!(spec.bundled.is_some());
        assert!(!spec.env.iter().any(|(key, _)| key == "ENGRAM_BIN"));
    }

    #[test]
    fn upgrade_target_accepts_engram_regardless_of_ascii_case() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::upgrade_target_accepts_engram_regardless_of_ascii_case",
                "http://127.0.0.1:7437",
            );
        }
        let root = std::env::current_dir().unwrap();
        for (i, name) in ["Engram.exe", "ENGRAM.EXE"].into_iter().enumerate() {
            let dir = root.join(i.to_string());
            fs::create_dir(&dir).unwrap();
            let path = dir.join(name);
            fixture(&path, OLD);
            let (_, target) = upgrade_target(Some(path.clone()), &Words::english()).unwrap();
            assert_eq!(target.path, dunce::canonicalize(path).unwrap());
            assert_eq!(PROBES.lock().unwrap()[i], target.path);
        }
    }

    #[test]
    fn setup_never_probes_another_engram_when_the_active_one_is_ineligible() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::setup_never_probes_another_engram_when_the_active_one_is_ineligible",
                "http://127.0.0.1:7437",
            );
        }
        let words = Words::english();
        let active = engram_bin().unwrap();
        let other_dir = active.parent().unwrap().join("other");
        fs::create_dir(&other_dir).unwrap();
        let other = other_dir.join(if cfg!(windows) {
            "engram.exe"
        } else {
            "engram"
        });
        let wrapper = "#!/bin/sh\n# path\tgithub.com/Gentleman-Programming/engram/v3/cmd/engram\necho engram 3.6.2\n";
        fixture(&active, wrapper);
        fixture(&other, OLD);
        // The Windows login PATH can precede the inherited one.
        pi_rpc::set_extra_path(vec![other_dir]);
        assert_eq!(pi_rpc::find_program("engram").as_ref(), Some(&other));
        let result = super::super::upgrade_engram(&|line| panic!("{line}"), &words);
        assert_eq!(
            result,
            Err(format!(
                "{} Engram: {}",
                words.install_cant_replace,
                active.display()
            ))
        );
        assert_eq!(fs::read_to_string(&active).unwrap(), wrapper);
        assert_eq!(fs::read_to_string(&other).unwrap(), OLD);
        assert!(PROBES.lock().unwrap().is_empty());
        assert!(!super::super::toolchain_dir().unwrap().exists());
        // Control: the other copy really is eligible and the probe is observable.
        let (_, target) = upgrade_target(Some(other), &words).unwrap();
        assert_eq!(*PROBES.lock().unwrap(), [target.path]);
    }

    #[test]
    fn setup_requests_a_manual_restart_for_a_remote_endpoint_or_failed_ps() {
        const REMOTE: &str = "http://other-host:7437";
        if !isolated_update() {
            for url in [REMOTE, "http://127.0.0.1:7437"] {
                run_update_apart(
                    "features::setup::extras::tests::setup_requests_a_manual_restart_for_a_remote_endpoint_or_failed_ps",
                    url,
                );
            }
            return;
        }
        let active = engram_bin().unwrap();
        // A matching local daemon cannot speak for a remote endpoint. For
        // loopback leave the ps response absent to simulate a failed command.
        let url = std::env::var("ENGRAM_URL").unwrap();
        assert_eq!(engram_base_url(), url);
        if url == REMOTE {
            fixture(
                &active.with_extension("ps"),
                "running (pid 42) on port 7437",
            );
        }
        let log = |line| panic!("unexpected command output: {line}");
        let warning = restart_engram_server(&active, "3.7.2", &log, &Words::english());
        assert_eq!(warning.as_deref(), Some(NOTICE));
        let probes = PROBES.lock().unwrap();
        if url == REMOTE {
            assert!(probes.is_empty());
        } else {
            assert_eq!(*probes, [active]);
        }
    }

    #[test]
    fn setup_installs_engram_but_leaves_another_instance_on_the_same_port_alone() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::setup_installs_engram_but_leaves_another_instance_on_the_same_port_alone",
                "http://127.0.0.1:7437",
            );
        }
        let active = engram_bin().unwrap();
        fixture(&active, OLD);
        fixture(
            &active.with_extension("ps"),
            "running (pid 42) on port 7437",
        );
        fixture(
            &active.with_extension("id"),
            "abcdef0123456789abcdef0123456789",
        );
        let words = Words::english();
        let lines = Mutex::new(Vec::new());
        let log = |line| lines.lock().unwrap().push(line);
        let result = super::super::install(super::super::CheckId::Engram, &log, &words);
        assert_eq!(result, Ok(Some(NOTICE.to_string())));
        assert_eq!(fs::read_to_string(&active).unwrap(), NEW);
        let target = dunce::canonicalize(active).unwrap();
        let installed = format!("Engram 3.7.2 {} {}.", words.installed_in, target.display());
        assert_eq!(lines.into_inner().unwrap(), [installed]);
    }

    #[test]
    fn backend_engram_upgrade_advises_a_conditional_restart_in_the_selected_language() {
        let catalog = gentle_core::locale::Catalog::builtin();
        let words = Words::of(|key| catalog.text("es", key).to_string());
        let update = backend_engram_upgrade(Ok("3.8.4".into()), &words).unwrap();
        assert_eq!(update.version, "3.8.4");
        assert_eq!(
            update.restart_warning.as_deref(),
            Some(
                "Engram 3.8.4 está instalado. No se pudo comprobar la versión del servidor. Si hay un servidor en ejecución con una versión anterior, reinícialo manualmente."
            )
        );
    }

    #[test]
    fn backend_engram_upgrade_preserves_the_installer_error() {
        assert_eq!(
            backend_engram_upgrade(Err("copy failed".into()), &Words::english()),
            Err("copy failed".into())
        );
    }

    #[test]
    fn local_upgrade_advises_only_when_the_server_version_is_unknown() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::local_upgrade_advises_only_when_the_server_version_is_unknown",
                "http://127.0.0.1:7437",
            );
        }
        let active = engram_bin().unwrap();
        fixture(&active, OLD);
        let words = Words::english();
        let advice = Some(
            "Engram 3.7.2 is installed. We couldn't check the server version. If a server is running an older version, restart it manually.",
        );
        for (body, expected) in [
            ("", advice),
            (r#"{"service":"engram"}"#, advice),
            (r#"{"service":"engram","version":"dev"}"#, advice),
            (r#"{"service":"engram","version":"v3.7.2"}"#, None),
            (r#"{"service":"engram","version":"3.8.0"}"#, None),
        ] {
            fs::write(active.with_extension("health"), body).unwrap();
            let lines = Mutex::new(Vec::new());
            let log = |line| lines.lock().unwrap().push(line);
            let update = super::super::upgrade_engram(&log, &words).unwrap();
            assert_eq!(update.version, "3.7.2");
            assert_eq!(update.restart_warning.as_deref(), expected, "{body}");
            assert_eq!(fs::read_to_string(&active).unwrap(), NEW);
            let target = dunce::canonicalize(&active).unwrap();
            let installed = format!("Engram 3.7.2 {} {}.", words.installed_in, target.display());
            assert_eq!(lines.into_inner().unwrap(), [installed]);
        }
    }

    #[test]
    fn setup_engram_restart_failure_is_not_a_server_success() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::setup_engram_restart_failure_is_not_a_server_success",
                "http://127.0.0.1:7437",
            );
        }
        let active = engram_bin().unwrap();
        let words = Words::english();
        fixture(
            &active.with_extension("ps"),
            "running (pid 42) on port 7437",
        );
        let lines = Mutex::new(Vec::new());
        let log = |line| lines.lock().unwrap().push(line);
        // Port alone is not enough. With a matching ID, the absent fixture
        // executable makes the restart command fail without starting Engram.
        let restart = || restart_engram_server(&active, "3.7.2", &log, &words);
        assert_eq!(restart().as_deref(), Some(NOTICE));
        assert!(lines.lock().unwrap().is_empty());
        fixture(&active.with_extension("id"), INSTANCE);
        assert_eq!(
            restart().as_deref(),
            Some("Engram 3.7.2 is installed. The server restart failed. Restart it manually.")
        );
        let output = lines.into_inner().unwrap();
        assert_eq!(output.len(), 2);
        assert_eq!(
            output[0],
            words.engram_restarting.replace("{version}", "3.7.2")
        );
        assert!(output[1].contains("engram restart"));
    }

    #[cfg(windows)]
    #[test]
    fn setup_retries_a_blocked_engram_update_in_place() {
        use std::os::windows::fs::OpenOptionsExt as _;
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::setup_retries_a_blocked_engram_update_in_place",
                "http://127.0.0.1:7437",
            );
        }
        let words = Words::english();
        let active = engram_bin().unwrap();
        let toolchain = super::super::toolchain_dir().unwrap();
        fixture(&active, OLD);
        let lines = Mutex::new(Vec::new());
        let log = |line| lines.lock().unwrap().push(line);
        let target = dunce::canonicalize(&active).unwrap();
        let lock = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(&active)
            .unwrap();
        let error = super::super::upgrade_engram(&log, &words).unwrap_err();
        assert!(error.ends_with(&words.engram_close), "{error}");
        assert_eq!(fs::read_to_string(&active).unwrap(), OLD);
        assert_eq!(fs::read_dir(&toolchain).unwrap().count(), 0);
        assert!(lines.lock().unwrap().is_empty());
        drop(lock);

        let upgrade = super::super::upgrade_engram(&log, &words).unwrap();
        assert_eq!(upgrade.version, "3.7.2");
        assert_eq!(upgrade.restart_warning.as_deref(), Some(NOTICE));
        assert_eq!(fs::read_to_string(&active).unwrap(), NEW);
        assert_eq!(fs::read_dir(&toolchain).unwrap().count(), 0);
        // No ps response: do not claim the listener is unmanaged.
        let installed = format!("Engram 3.7.2 {} {}.", words.installed_in, target.display());
        assert_eq!(lines.into_inner().unwrap(), [installed]);
    }

    #[test]
    fn a_wrapper_is_not_a_missing_engram() {
        let words = Words::english();
        let dir = fetch::Staging::new(&std::env::temp_dir(), "engram-wrapper", &words).unwrap();
        let wrapper = dir.0.join("engram.exe");
        std::fs::write(&wrapper, b"wrapper").unwrap();
        let missing = upgrade_target(None, &words).unwrap_err();
        assert_eq!(missing, words.engram_not_installed);
        assert_ne!(upgrade_target(Some(wrapper), &words).unwrap_err(), missing);
    }

    #[test]
    fn engram_bin_is_judged_the_way_it_is_run() {
        let words = Words::english();
        // An absolute path to a program that runs: this test's own binary.
        let real = std::env::current_exe().expect("the test binary has a path");
        assert_eq!(stale_engram_bin(&real, &words), None);

        // A bare name is resolved on the PATH, the way the override is run.
        let on_path = Path::new(if cfg!(windows) { "cmd" } else { "sh" });
        assert_eq!(stale_engram_bin(on_path, &words), None);

        // A path that names nothing is reported, with the path in the message.
        let missing = std::env::temp_dir().join(format!("gs-no-engram-{}", std::process::id()));
        let why = stale_engram_bin(&missing, &words).expect("a missing ENGRAM_BIN is reported");
        assert!(why.contains("ENGRAM_BIN"), "{why}");
        assert!(why.contains(&missing.display().to_string()), "{why}");

        // So is a name that is on no PATH, and a folder is not a program.
        assert!(stale_engram_bin(Path::new("gs-no-such-engram-anywhere"), &words).is_some());
        assert!(stale_engram_bin(&std::env::temp_dir(), &words).is_some());
    }

    /// A folder with a `node` and an `npm` running the given shell bodies.
    #[cfg(unix)]
    struct FakeNode(PathBuf);

    #[cfg(unix)]
    impl FakeNode {
        fn new(name: &str, node: &str, npm: &str) -> Self {
            use std::os::unix::fs::PermissionsExt as _;

            let dir = std::env::temp_dir().join(format!("gs-node-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, body) in [("node", node), ("npm", npm)] {
                let path = dir.join(file);
                std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Self(dir)
        }

        fn node(&self) -> PathBuf {
            self.0.join("node")
        }

        fn npm(&self) -> PathBuf {
            self.0.join("npm")
        }
    }

    #[cfg(unix)]
    impl Drop for FakeNode {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// npm's first run after an install can be slow (the system scanning
    /// its new files): past the deadline it is late, not missing; given the
    /// first run's time it answers, and the look after it finds it warm.
    #[cfg(unix)]
    #[test]
    fn a_slow_first_npm_run_is_late_not_missing() {
        use super::super::probe::DEADLINE;

        let cold = "[ -f \"$0.warm\" ] || { sleep 3; : > \"$0.warm\"; }\necho 10.9.9";
        let fake = FakeNode::new("cold-npm", "echo v22.23.5", cold);
        let (node, npm) = (fake.node(), fake.npm());
        let words = Words::english();
        assert_eq!(
            node_status(&node, Some(&npm), Duration::from_secs(1), &words),
            Err(Status::Failed(
                "Node 22.23.5 found, but npm didn't answer within 1s".into()
            ))
        );
        let found = Ok("Node 22.23.5 · npm 10.9.9".to_string());
        assert_eq!(node_status(&node, Some(&npm), FIRST_RUN, &words), found);
        assert_eq!(node_status(&node, Some(&npm), DEADLINE, &words), found);
    }

    /// npm not on the PATH, npm failing and node not answering in time each
    /// say what happened.
    #[cfg(unix)]
    #[test]
    fn node_and_npm_problems_are_told_apart() {
        use super::super::probe::DEADLINE;

        let broken = FakeNode::new("broken-npm", "echo v22.23.5", "exit 1");
        let words = Words::english();
        assert_eq!(
            node_status(&broken.node(), None, DEADLINE, &words),
            Err(Status::Missing("Node 22.23.5 found, but not npm".into()))
        );
        assert_eq!(
            node_status(&broken.node(), Some(&broken.npm()), DEADLINE, &words),
            Err(Status::Failed(format!(
                "Node 22.23.5 found, but {} doesn't run",
                broken.npm().display()
            )))
        );
        let slow = FakeNode::new("slow-node", "exec sleep 5", "echo 10.9.9");
        assert_eq!(
            node_status(
                &slow.node(),
                Some(&slow.npm()),
                Duration::from_secs(1),
                &words
            ),
            Err(Status::Failed(format!(
                "{} didn't answer within 1s",
                slow.node().display()
            )))
        );
    }
}
