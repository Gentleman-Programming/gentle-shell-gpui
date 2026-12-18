//! Node, Go, Git, Engram, the provider and the Claude Code sign-in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gentle_core::backend::Backend;

use serde_json::Value;

use super::gentle::bridge_version;
use super::probe::{
    Answer, FIRST_RUN, ask, go_version, os_release_value, output_of, parse_version, run_logged,
    show_version,
};
use super::{Fix, Log, MIN_ENGRAM, MIN_GO, MIN_NODE, Status, Words, fetch, refresh_paths};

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
    engram_bin().or_else(|| pi_rpc::find_program("engram"))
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
pub fn install_engram(log: &Log, words: &Words) -> Result<(), String> {
    if let Some(choice) = super::remote::backend() {
        return super::remote::install_engram(&choice, log, words).map(drop);
    }
    if let Some(why) = engram_bin_problem(words) {
        return Err(why);
    }
    // An Engram that is there but too old is updated where it is, never
    // shadowed by a second copy.
    if engram().is_some() {
        return upgrade_engram(log, words).map(drop);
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
            Ok(()) => return Ok(()),
            Err(e) => log(format!("{e} {}", words.engram_downloading_release)),
        }
    }
    fetch::install_engram_release(log, words)?;
    refresh_paths();
    match check_engram(words) {
        (Status::Ok(_), _) => Ok(()),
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
/// name or a Windows path without `.exe`, resolved the way it is run. Only a
/// file named `engram` that is Engram's own build
/// (`gentle_core::engram::is_engram_binary`) and answers `version` counts, so
/// a shim, wrapper script or launcher in front of Engram is never replaced.
fn existing_engram_path(path: Option<PathBuf>) -> Option<PathBuf> {
    let path = path?;
    let resolved = pi_rpc::find_program(&path.to_string_lossy()).unwrap_or(path);
    let real = dunce::canonicalize(&resolved).unwrap_or(resolved);
    let named_engram = real.file_stem().is_some_and(|stem| stem == "engram");
    (real.is_file()
        && named_engram
        && std::fs::read(&real).is_ok_and(|bytes| gentle_core::engram::is_engram_binary(&bytes))
        && output_of(&real, &["version"]).is_some_and(|text| engram_version_of(&text).is_some()))
    .then_some(real)
}

/// Update Engram where it is installed: `brew upgrade` for Homebrew's, else
/// the latest release binary replaces every existing Engram binary in place
/// (`engram()` and the one on the base PATH outside the app), never a copy
/// Gentle Shell itself manages. The version that runs afterwards.
pub fn upgrade_engram(log: &Log, words: &Words) -> Result<String, String> {
    if let Some(choice) = super::remote::backend() {
        return super::remote::install_engram(&choice, log, words);
    }
    if let Some(why) = engram_bin_problem(words) {
        return Err(why);
    }
    let app_path = existing_engram_path(engram());
    let system_path = existing_engram_path(pi_rpc::find_program_outside_app("engram"));
    let bundled = [app_path.as_deref(), system_path.as_deref()]
        .into_iter()
        .flatten()
        .any(gentle_core::engram::bundled_runtime_engram);
    let targets = gentle_core::engram::update_targets(app_path.as_deref(), system_path.as_deref());
    if targets.is_empty() {
        return Err(if bundled {
            words.engram_managed_by_shell.clone()
        } else {
            words.engram_not_installed.clone()
        });
    }
    // Homebrew's copy is only ever updated by `brew`, never replaced in place.
    let (cellar, replace): (Vec<PathBuf>, Vec<PathBuf>) = targets
        .into_iter()
        .partition(|target| !cfg!(windows) && gentle_core::engram::homebrew_cellar(target));
    if let Some(target) = cellar.first() {
        let brew =
            brew().ok_or_else(|| format!("{} {}", words.engram_brew_missing, target.display()))?;
        let _ = output_of(&brew, &["trust", "gentleman-programming/tap"]);
        let mut command = pi_rpc::command(&brew);
        command.args(["upgrade", "gentleman-programming/tap/engram"]);
        log(words.engram_brew_updating.clone());
        run_logged(command, "brew upgrade", log, words)?;
    }
    if !replace.is_empty() {
        let (_staging, found, version) =
            fetch::download_engram(std::env::consts::OS, std::env::consts::ARCH, log, words)?;
        for target in &replace {
            if let Err(error) = fetch::place_binary(&found, target, words) {
                // An earlier target may already run the new version.
                refresh_paths();
                return Err(error);
            }
            log(format!(
                "Engram {version} {} {}.",
                words.installed_in,
                target.display()
            ));
        }
    }
    refresh_paths();
    let version = engram_version().ok_or_else(|| words.engram_updated_but_no_run.clone())?;
    restart_engram_server(&version, log, words);
    Ok(version)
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

/// The version the local Engram server serves, from `/health`; `None` when
/// nothing answers, or it isn't Engram's answer with a version. The same
/// endpoint, token and no-proxy rule as the Memory screen's reads
/// (`features::memory::client`), with a shorter timeout.
fn engram_health_version() -> Option<String> {
    let base = engram_base_url();
    let agent: ureq::Agent = crate::shared::http::config()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(ENGRAM_HEALTH_TIMEOUT))
        .build()
        .into();
    let mut request = agent.get(format!("{base}/health"));
    if let Ok(token) = std::env::var("ENGRAM_HTTP_TOKEN")
        && !token.is_empty()
    {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.call().ok()?;
    let body = response.body_mut().read_to_string().ok()?;
    let json: Value = serde_json::from_str(&body).ok()?;
    gentle_core::engram::health_version(&json)
}

/// After the binary was updated, a server already running may still serve the
/// old version: restart it when `engram ps` reports a daemon `engram run -d`
/// manages, and leave — only report — any other listener.
fn restart_engram_server(installed: &str, log: &Log, words: &Words) {
    let Some(served) = engram_health_version() else {
        return;
    };
    if !gentle_core::engram::server_version_older(&served, installed) {
        return;
    }
    let Some(engram) = engram() else {
        return;
    };
    let ps = output_of(&engram, &["ps"]).unwrap_or_default();
    let managed_port = gentle_core::engram::managed_daemon_port(&ps);
    let health_port = gentle_core::engram::loopback_port(&engram_base_url());
    match gentle_core::engram::server_update(Some(&served), installed, managed_port, health_port) {
        gentle_core::engram::ServerUpdate::Nothing => {}
        gentle_core::engram::ServerUpdate::Report => {
            log(words.engram_server_unmanaged.clone());
        }
        gentle_core::engram::ServerUpdate::Restart { port } => {
            let mut command = pi_rpc::command(&engram);
            // The port `ps` named, never one `ENGRAM_PORT` would pick.
            command.args(["restart", "-p", &port.to_string()]);
            log(words.engram_restarting.replace("{version}", installed));
            if let Err(error) = run_logged(command, "engram restart", log, words) {
                log(error);
            }
            match engram_health_version() {
                Some(now) => log(words.engram_server_serves.replace("{version}", &now)),
                None => log(words.engram_server_no_answer.clone()),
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
