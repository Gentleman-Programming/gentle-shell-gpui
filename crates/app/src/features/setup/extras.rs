//! Node, Go, Git, Engram, the provider and the Claude Code sign-in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gentle_core::backend::Backend;
use gentle_core::engram;
use serde_json::Value;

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
    engram_bin().or_else(|| pi_rpc::LaunchOptions::current().user_engram())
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

fn backend_engram_install(
    installed: Result<String, String>,
    words: &Words,
) -> Result<Option<String>, String> {
    backend_engram_upgrade(installed, words).map(|upgrade| upgrade.restart_warning)
}

/// Homebrew's tap when Homebrew is there, else the GitHub release binary;
/// in the backend agents run in, when there is one.
pub fn install_engram(log: &Log, words: &Words) -> Result<Option<String>, String> {
    if let Some(choice) = super::remote::backend() {
        let installed = super::remote::install_engram(&choice, log, words);
        return backend_engram_install(installed, words);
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
    let error = format!("{} Engram: {}", words.install_cant_replace, path.display());
    let broken = || format!("{error}. {}", words.engram_broken);
    let failure = |e| fetch::engram_io_error(&error, e, words);
    let wrapper = || format!("{error}. {}", words.engram_wrapper);
    let resolved = pi_rpc::find_program(&path.to_string_lossy()).ok_or_else(broken)?;
    let real = dunce::canonicalize(&resolved).map_err(failure)?;
    if gentle_core::engram::bundled_runtime_engram(&real) {
        return Err(words.engram_managed_by_shell.clone());
    }
    if real
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_none_or(|stem| !stem.eq_ignore_ascii_case("engram"))
    {
        return Err(wrapper());
    }
    let target = fetch::UpgradeTarget::capture(real).map_err(failure)?;
    if !gentle_core::engram::is_engram_binary(&target.bytes) {
        return Err(wrapper());
    }
    version_at(&target.path).ok_or_else(broken)?;
    Ok((resolved, target))
}

// Only the external calls are substituted in the isolated update tests.
#[cfg(not(test))]
use super::{fetch::download_engram_for, probe::output_of as engram_output};
#[cfg(test)]
use tests::{download_engram_for, engram_output};

fn version_at(path: &Path) -> Option<String> {
    engram_version_of(&engram_output(path, &["version"])?)
}

fn backend_engram_upgrade(
    installed: Result<String, String>,
    words: &Words,
) -> Result<EngramUpgrade, String> {
    let version = installed?;
    Ok(EngramUpgrade {
        restart_warning: engram_restart_warning(&version, None, words),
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
        let (_staging, found, version) = download_engram_for(
            std::env::consts::OS,
            std::env::consts::ARCH,
            fetch::EngramDownload::InPlace,
            log,
            words,
        )?;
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
    let served = engram_health_version(&engram_base_url());
    Ok(EngramUpgrade {
        restart_warning: engram_restart_warning(&version, served.as_deref(), words),
        version,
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

/// The version the Memory endpoint serves, without credentials, redirects or a proxy.
fn engram_health_version(base: &str) -> Option<String> {
    #[cfg(test)]
    if tests::isolated_update() {
        if let Ok(body) = std::fs::read_to_string(engram_bin()?.with_extension("health")) {
            return engram::health_version(&serde_json::from_str(&body).ok()?);
        }
        return engram::health_version(&serde_json::json!({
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
    engram::health_version(&json)
}

/// A backend install cannot check the server through this computer's endpoint.
fn engram_restart_warning(installed: &str, served: Option<&str>, words: &Words) -> Option<String> {
    let message = match served.and_then(|version| engram::server_version_older(version, installed))
    {
        Some(false) => return None,
        Some(true) => &words.engram_server_older,
        None => &words.engram_server_unknown,
    };
    Some(message.replace("{version}", installed))
}

// ── Provider and Claude Code ───────────────────────────────────────────────

/// Missing files are normal on first run. An unreadable or malformed
/// file is not evidence that the user has no provider.
fn json_keys(path: &Path, field: Option<&str>) -> Option<Vec<String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let value: Value = serde_json::from_str(&text).ok()?;
    let mut keys = value.as_object()?;
    if let Some(field) = field {
        let Some(nested) = keys.get(field) else {
            return Some(Vec::new());
        };
        keys = nested.as_object()?;
    }
    // A provider name without a record is not a confirmed connection.
    let providers: Vec<_> = keys
        .iter()
        .filter(|(_, entry)| entry.as_object().is_some_and(|record| !record.is_empty()))
        .map(|(name, _)| name.clone())
        .collect();
    (keys.is_empty() || !providers.is_empty()).then_some(providers)
}

/// The variables Pi reads a provider's key from (`env-api-keys.js`).
const ENV_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "XAI_API_KEY",
    "MISTRAL_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_OAUTH_TOKEN",
    "COPILOT_GITHUB_TOKEN",
    "AZURE_OPENAI_API_KEY",
    "GOOGLE_CLOUD_API_KEY",
    "DEEPSEEK_API_KEY",
    "NVIDIA_API_KEY",
    "CEREBRAS_API_KEY",
    "TYPESAFE_API_KEY",
    "RADIUS_API_KEY",
    "AI_GATEWAY_API_KEY",
    "ZAI_API_KEY",
    "ZAI_CODING_CN_API_KEY",
    "MINIMAX_API_KEY",
    "MINIMAX_CN_API_KEY",
    "MOONSHOT_API_KEY",
    "HF_TOKEN",
    "FIREWORKS_API_KEY",
    "TOGETHER_API_KEY",
    "BASETEN_API_KEY",
    "OPENCODE_API_KEY",
    "KIMI_API_KEY",
    "META_API_KEY",
    "ANT_LING_API_KEY",
    "QWEN_TOKEN_PLAN_API_KEY",
    "QWEN_TOKEN_PLAN_TEAM_API_KEY",
    "QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY",
    "QWEN_TOKEN_PLAN_CN_API_KEY",
    "QWEN_TOKEN_PLAN_TEAM_CN_API_KEY",
    "QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY",
    "XIAOMI_API_KEY",
    "XIAOMI_TOKEN_PLAN_CN_API_KEY",
    "XIAOMI_TOKEN_PLAN_AMS_API_KEY",
    "XIAOMI_TOKEN_PLAN_SGP_API_KEY",
];

/// Part of a cloud account Pi may use; alone they prove nothing.
const ENV_HINTS: &[&str] = &[
    "CLOUDFLARE_API_KEY",
    "AWS_PROFILE",
    "AWS_ACCESS_KEY_ID",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "GOOGLE_CLOUD_PROJECT",
    "GCLOUD_PROJECT",
    "ANTHROPIC_FEDERATION_RULE_ID",
];

fn environment_has(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn environment_key(has: impl Fn(&str) -> bool) -> Option<&'static str> {
    ENV_KEYS.iter().copied().find(|name| has(name))
}

/// Whether the environment signs a provider in; `None` when it may.
fn environment_connected(has: impl Fn(&str) -> bool) -> Option<bool> {
    if environment_key(&has).is_some() {
        return Some(true);
    }
    (!ENV_HINTS.iter().any(|name| has(name))).then_some(false)
}

/// The welcome never starts an agent to discover its models. Antigravity
/// has no lightweight status command, so its presence alone is inconclusive.
pub(crate) fn welcome_connected() -> Option<bool> {
    let agent = pi_rpc::this_computer_homes().agent;
    let has_any = |file: &str, field| Some(!json_keys(&agent.join(file), field)?.is_empty());
    connected(
        has_any("auth.json", None),
        environment_connected(environment_has),
        || match pi_rpc::find_program("claude") {
            Some(program) => super::gentle::claude_signed_in(&program),
            None => Some(false),
        },
        || pi_rpc::find_program("agy").is_some(),
        || has_any("models.json", Some("providers")),
    )
}

/// Whether any provider is connected, from what each place says; `None` when
/// that is unclear. The last three are only asked when the ones before don't
/// settle it: they look for programs, run one or read another file.
fn connected(
    auth: Option<bool>,
    environment: Option<bool>,
    claude: impl FnOnce() -> Option<bool>,
    agy_installed: impl FnOnce() -> bool,
    custom_models: impl FnOnce() -> Option<bool>,
) -> Option<bool> {
    if environment == Some(true) || auth == Some(true) {
        return Some(true);
    }
    if standalone_status(claude(), agy_installed())? {
        return Some(true);
    }
    auth?;
    environment?;
    // A custom provider definition need not include credentials.
    (!custom_models()?).then_some(false)
}

fn standalone_status(claude: Option<bool>, agy_installed: bool) -> Option<bool> {
    match claude {
        Some(true) => Some(true),
        Some(false) if !agy_installed => Some(false),
        _ => None,
    }
}

/// Claude Code runs directly, independently of the Shell's providers.
/// `unchecked` is what to say when nothing else is found.
pub fn check_provider(
    agent: &Path,
    claude_login: Option<bool>,
    unchecked: Option<&str>,
    words: &Words,
) -> (Status, Fix) {
    if claude_login == Some(true) {
        return (Status::Ok(words.subscription.clone()), Fix::None);
    }
    let mut found = json_keys(&agent.join("auth.json"), None).unwrap_or_default();
    found.extend(json_keys(&agent.join("models.json"), Some("providers")).unwrap_or_default());
    if !found.is_empty() {
        return (
            Status::Ok(format!("{} {}", words.provider_signed_in, found.join(", "))),
            Fix::None,
        );
    }
    if let Some(key) = environment_key(environment_has) {
        return (
            Status::Ok(format!("{key} {}", words.provider_key_set)),
            Fix::None,
        );
    }
    let missing = unchecked.unwrap_or(&words.provider_none);
    (Status::Missing(missing.into()), Fix::SignIn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write as _;

    #[test]
    fn first_run_unverified_subscription_is_not_a_sign_out() {
        assert_eq!(standalone_status(None, false), None);
        assert_eq!(standalone_status(Some(false), true), None);
        assert_eq!(standalone_status(Some(false), false), Some(false));
        assert_eq!(standalone_status(Some(true), true), Some(true));
    }

    #[test]
    fn first_run_says_what_all_the_places_together_say() {
        let (yes, no, unclear) = (Some(true), Some(false), None);
        for (auth, environment, claude, agy, models, says) in [
            // Any one that is sure of a provider is enough.
            (yes, no, no, false, no, yes),
            (yes, unclear, unclear, true, unclear, yes),
            (no, yes, no, false, no, yes),
            (unclear, yes, unclear, true, unclear, yes),
            (no, no, yes, false, no, yes),
            (unclear, unclear, yes, true, unclear, yes),
            // There is none only when every one is sure.
            (no, no, no, false, no, no),
            (unclear, no, no, false, no, unclear),
            (no, unclear, no, false, no, unclear),
            (no, no, unclear, false, no, unclear),
            (no, no, no, true, no, unclear),
            (no, no, no, false, unclear, unclear),
            // A provider of the user's own may have no credentials.
            (no, no, no, false, yes, unclear),
        ] {
            assert_eq!(
                connected(auth, environment, || claude, || agy, || models),
                says,
                "{auth:?} {environment:?} {claude:?} {agy} {models:?}"
            );
        }
        // No program is looked for, nor run, once it is known.
        let never = || unreachable!();
        assert_eq!(connected(yes, no, never, || unreachable!(), never), yes);
    }

    #[test]
    fn first_run_environment_sign_ins_are_not_a_sign_out() {
        let only = |set: &'static str| environment_connected(move |name| name == set);
        for key in ["DEEPSEEK_API_KEY", "ANTHROPIC_OAUTH_TOKEN", "HF_TOKEN"] {
            assert_eq!(only(key), Some(true), "{key}");
        }
        // Cloud accounts need more than one value, so one is inconclusive.
        for hint in ["AWS_PROFILE", "GOOGLE_CLOUD_PROJECT", "CLOUDFLARE_API_KEY"] {
            assert_eq!(only(hint), None, "{hint}");
        }
        assert_eq!(only("PATH"), Some(false));
    }

    #[test]
    fn first_run_null_provider_is_not_a_sign_in() {
        let path = std::env::temp_dir().join(format!("gs-null-provider-{}", std::process::id()));
        std::fs::write(&path, r#"{"anthropic":null}"#).unwrap();
        let providers = json_keys(&path, None);
        std::fs::remove_file(path).unwrap();
        assert_eq!(providers, None);
    }

    #[test]
    fn first_run_claude_subscription_needs_no_bridge() {
        let words = Words::english();
        let agent = std::env::temp_dir().join("no-agent-home");
        assert_eq!(
            check_provider(&agent, Some(true), None, &words),
            (Status::Ok("Anthropic · subscription".into()), Fix::None)
        );
    }

    /// S1: Antigravity's program alone says neither that somebody is signed in
    /// nor that nobody is.
    #[test]
    fn an_unchecked_subscription_is_not_a_missing_provider() {
        if environment_key(environment_has).is_some() {
            return;
        }
        let words = Words::english();
        let agent = std::env::temp_dir().join("no-agent-home");
        let unchecked = "Gemini · subscription: installed, but its sign-in couldn't be checked";
        assert_eq!(words.provider_unchecked, unchecked);
        let check = |claude, unchecked| check_provider(&agent, claude, unchecked, &words);
        assert_eq!(
            check(Some(false), Some(unchecked)),
            (Status::Missing(unchecked.into()), Fix::SignIn)
        );
        assert_eq!(
            check(Some(true), Some(unchecked)),
            (Status::Ok("Anthropic · subscription".into()), Fix::None)
        );
        assert_eq!(
            check(Some(false), None),
            (Status::Missing("No provider signed in".into()), Fix::SignIn)
        );
    }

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
    const NOTICE: &str =
        "Engram 3.7.2 is installed. The server still runs an older version. Restart it manually.";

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

    pub(super) fn download_engram_for(
        os: &str,
        arch: &str,
        purpose: fetch::EngramDownload,
        log: &Log,
        words: &Words,
    ) -> Result<(fetch::Staging, PathBuf, String), String> {
        assert!(isolated_update());
        let mut release = fetch::Release {
            version: "3.7.2".into(),
            assets: vec![("checksums.txt".into(), "fixture".into())],
        };
        let dir = super::super::toolchain_dir().unwrap();
        if let Some(active) = engram_bin() {
            if active.with_extension("no-sums").exists() {
                release.assets.clear();
            }
            if let Ok(sums) = fs::read_to_string(active.with_extension("sums")) {
                let name = fetch::engram_asset(&release.version, os, arch).unwrap();
                release.assets = serve_engram_download(name, sums);
                return fetch::download_engram_release(
                    release, &dir, os, arch, purpose, log, words,
                );
            }
        }
        release.engram_checksums(purpose, words)?;
        let staging = fetch::engram_download_staging(&dir, words)?;
        let found = staging.0.join("engram.exe");
        fs::write(&found, NEW).unwrap();
        Ok((staging, found, release.version))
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
            // Winsock needs SystemRoot to load its providers for loopback downloads.
            #[cfg(windows)]
            command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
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

    fn assert_user_engram_wins(managed: &Path, external: &Path) {
        fixture(external, OLD);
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
        assert_user_engram_wins(&managed, &external);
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
        assert_user_engram_wins(&managed, &external);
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
                "{} Engram: {}. This may be a wrapper. Set ENGRAM_BIN to the Engram executable or update it with its installer.",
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
    fn setup_only_advises_a_manual_restart_even_for_a_matching_local_daemon() {
        if !isolated_update() {
            for url in ["http://127.0.0.1:7437", "http://other-host:7437"] {
                run_update_apart(
                    "features::setup::extras::tests::setup_only_advises_a_manual_restart_even_for_a_matching_local_daemon",
                    url,
                );
            }
            return;
        }
        assert_eq!(engram_base_url(), std::env::var("ENGRAM_URL").unwrap());
        let active = engram_bin().unwrap();
        fixture(&active, OLD);
        fixture(
            &active.with_extension("ps"),
            "running (pid 42) on port 7437",
        );
        fixture(&active.with_extension("id"), INSTANCE);
        let words = Words::english();
        let target = dunce::canonicalize(&active).unwrap();
        let installed = format!("Engram 3.7.2 {} {}.", words.installed_in, target.display());
        let log = |line| {
            // Reject the restart announcement before it can spawn a process.
            assert_eq!(line, installed);
            // Only the binary's version checks should have run by this point.
            PROBES.lock().unwrap().clear();
        };
        let result = super::super::install(super::super::CheckId::Engram, &log, &words);
        assert_eq!(result, Ok(Some(NOTICE.to_string())));
        assert_eq!(fs::read_to_string(&active).unwrap(), NEW);
        assert!(PROBES.lock().unwrap().is_empty());
    }

    #[test]
    fn setup_preserves_the_conditional_restart_warning_after_a_backend_install() {
        assert_eq!(
            backend_engram_install(Ok("3.8.4".into()), &Words::english()),
            Ok(Some(
                "Engram 3.8.4 is installed. We couldn't check the server version. If a server is running an older version, restart it manually.".into()
            ))
        );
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
        let installed = format!("Engram 3.7.2 {} {}.", words.installed_in, target.display());
        assert_eq!(lines.into_inner().unwrap(), [installed]);
    }

    // Only the release metadata is simulated. The real downloader hashes these
    // bytes and must reject them before attempting to unpack the archive.
    fn serve_engram_download(name: String, sums: String) -> Vec<(String, String)> {
        use std::io::{BufRead as _, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for body in ["not an archive", &sums] {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        vec![
            (name, format!("{base}/archive")),
            ("checksums.txt".into(), format!("{base}/checksums.txt")),
        ]
    }

    #[test]
    fn local_upgrade_preserves_engram_when_the_download_fails_verification() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::local_upgrade_preserves_engram_when_the_download_fails_verification",
                "http://127.0.0.1:7437",
            );
        }
        let active = engram_bin().unwrap();
        fixture(&active, OLD);
        let name =
            fetch::engram_asset("3.7.2", std::env::consts::OS, std::env::consts::ARCH).unwrap();
        for (digest, expected) in [
            (
                "0".repeat(64),
                format!("{name} doesn't match its published checksum; refusing to install it."),
            ),
            (
                "not-a-sha256".into(),
                format!(
                    "The checksums list has no entry for {name}; refusing to install an unverified download."
                ),
            ),
        ] {
            fs::write(active.with_extension("sums"), format!("{digest}  {name}\n")).unwrap();
            PROBES.lock().unwrap().clear();
            let error = super::super::upgrade_engram(&|_| {}, &Words::english()).unwrap_err();
            assert_eq!(error, expected);
            assert_eq!(fs::read(&active).unwrap(), OLD.as_bytes());
            assert_eq!(PROBES.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn local_upgrade_rejects_a_release_without_checksums() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::local_upgrade_rejects_a_release_without_checksums",
                "http://127.0.0.1:7437",
            );
        }
        let active = engram_bin().unwrap();
        fixture(&active, OLD);
        fs::write(active.with_extension("no-sums"), "").unwrap();
        let lines = Mutex::new(Vec::new());
        let log = |line| lines.lock().unwrap().push(line);
        let error = super::super::upgrade_engram(&log, &Words::english()).unwrap_err();
        assert_eq!(
            error,
            "Engram 3.7.2 publishes no checksums; refusing to install an unverified download."
        );
        assert_eq!(fs::read_to_string(&active).unwrap(), OLD);
        assert_eq!(PROBES.lock().unwrap().len(), 1);
        assert!(lines.into_inner().unwrap().is_empty());
    }

    #[test]
    fn broken_engram_reports_how_to_repair_the_active_copy() {
        if !isolated_update() {
            return run_update_apart(
                "features::setup::extras::tests::broken_engram_reports_how_to_repair_the_active_copy",
                "http://127.0.0.1:7437",
            );
        }
        let active = engram_bin().unwrap();
        let broken = OLD.replace("3.6.2", "unknown");
        fixture(&active, &broken);
        let catalog = gentle_core::locale::Catalog::builtin();
        let words = Words::of(|key| catalog.text("es", key).to_string());
        let error = super::super::upgrade_engram(&|line| panic!("{line}"), &words).unwrap_err();
        assert_eq!(
            error,
            format!(
                "{} Engram: {}. No se pudo comprobar la versión. Reinstala Engram y vuelve a intentarlo.",
                words.install_cant_replace,
                active.display()
            )
        );
        assert_eq!(fs::read_to_string(&active).unwrap(), broken);
        assert!(!super::super::toolchain_dir().unwrap().exists());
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
