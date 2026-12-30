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

/// Where the Engram Setup checks and runs comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EngramSource {
    /// `ENGRAM_BIN`.
    Override,
    /// The PATH, the app's toolchain first.
    Path,
    /// The self-contained Gentle Shell's own copy, which its installer
    /// updates (issue #1058).
    GentleShell,
}

/// `bin` (`ENGRAM_BIN`), else what `on_path` finds, else the copy a
/// self-contained Gentle Shell keeps in `<prefix>/runtime`, beside the
/// `<prefix>/bin/gentle-shell` that `launcher` returns. That copy isn't on
/// the PATH, so without it Setup offered to install a second one.
///
/// A copy the app itself downloaded into its toolchain (`own_bin`, which
/// comes first on its PATH) yields to Gentle Shell's: it is what Setup
/// installed before it knew about that copy, and its installer keeps that
/// one current. Engram found anywhere else on the PATH still wins.
fn locate_engram(
    bin: Option<PathBuf>,
    on_path: impl FnOnce() -> Option<PathBuf>,
    own_bin: Option<PathBuf>,
    launcher: impl FnOnce() -> Option<PathBuf>,
) -> Option<(PathBuf, EngramSource)> {
    if let Some(bin) = bin {
        return Some((bin, EngramSource::Override));
    }
    let bundled = || {
        let launcher = launcher()?;
        let prefix = launcher.parent()?.parent()?;
        runtime_engram(&prefix.join("runtime")).map(|found| (found, EngramSource::GentleShell))
    };
    match on_path() {
        Some(found) if in_dir(&found, own_bin.as_deref()) => {
            Some(bundled().unwrap_or((found, EngramSource::Path)))
        }
        Some(found) => Some((found, EngramSource::Path)),
        None => bundled(),
    }
}

/// Whether `file` sits right in `dir`, links and `.`/`..` resolved where
/// the disk allows.
fn in_dir(file: &Path, dir: Option<&Path>) -> bool {
    let Some(dir) = dir else {
        return false;
    };
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    file.parent()
        .is_some_and(|parent| real(parent) == real(dir))
}

/// The binary of the Engram a self-contained Gentle Shell keeps in its
/// `runtime` folder (`engram-<version>/engram`, `engram.exe` on Windows):
/// [`gentle_core::engram::newest_runtime_engram`] picks the folder.
fn runtime_engram(runtime: &Path) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "engram.exe"
    } else {
        "engram"
    };
    let names: Vec<(String, bool)> = std::fs::read_dir(runtime)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let has_binary = entry.path().join(exe).is_file();
            Some((name, has_binary))
        })
        .collect();
    let chosen = gentle_core::engram::newest_runtime_engram(
        names.iter().map(|(name, has)| (name.as_str(), *has)),
    )?;
    Some(runtime.join(chosen).join(exe))
}

fn located_engram() -> Option<(PathBuf, EngramSource)> {
    locate_engram(
        engram_bin(),
        || pi_rpc::find_program("engram"),
        crate::features::setup::toolchain_dir().map(|toolchain| toolchain.join("bin")),
        pi_rpc::bundled_launcher,
    )
}

fn engram() -> Option<PathBuf> {
    located_engram().map(|(found, _)| found)
}

/// Whether the Engram on this computer is the self-contained Gentle Shell's
/// own copy. Its installer updates it, so neither Setup nor Configuration
/// installs or updates another: a second copy in the app's toolchain would win
/// on the PATH and leave Gentle Shell's behind.
pub fn engram_from_gentle_shell() -> bool {
    super::remote::backend().is_none()
        && matches!(located_engram(), Some((_, EngramSource::GentleShell)))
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
    match located_engram() {
        Some((found, source)) => {
            engram_probed(output_of(&found, &["version"]).as_deref(), source, words)
        }
        None => (Status::Missing(words.not_installed.clone()), Fix::Auto),
    }
}

/// What `engram version` answered (`None`: it didn't run) for an Engram from
/// `source`. Gentle Shell's own copy that doesn't answer is broken, not
/// missing: its installer repairs it, so nothing is offered to install over it.
pub(super) fn engram_probed(
    text: Option<&str>,
    source: EngramSource,
    words: &Words,
) -> (Status, Fix) {
    match (text, source) {
        (Some(text), source) => engram_check(text, source, words),
        (None, EngramSource::GentleShell) => (
            Status::Failed(words.engram_bundled_failed.clone()),
            Fix::None,
        ),
        (None, _) => (Status::Missing(words.not_installed.clone()), Fix::Auto),
    }
}

/// Whether Setup may update the Engram from `source`: Gentle Shell's own copy
/// is updated by Gentle Shell's installer, so the update says so instead.
pub(super) fn upgradable(source: EngramSource, words: &Words) -> Result<(), String> {
    match source {
        EngramSource::GentleShell => Err(words.engram_bundled_updates_itself.clone()),
        EngramSource::Override | EngramSource::Path => Ok(()),
    }
}

/// [`engram_status`] for an Engram from `source`: never offers to install
/// over the copy Gentle Shell keeps, even when it is outdated.
pub(super) fn engram_check(text: &str, source: EngramSource, words: &Words) -> (Status, Fix) {
    let (status, fix) = engram_status(text, words);
    match source {
        EngramSource::GentleShell => (status, Fix::None),
        _ => (status, fix),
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

/// Update Engram the way it was installed: `brew upgrade` for Homebrew's,
/// else the latest release binary into the app's toolchain (which comes
/// first on the app's PATH). The version it runs afterwards.
pub fn upgrade_engram(log: &Log, words: &Words) -> Result<String, String> {
    if let Some(choice) = super::remote::backend() {
        return super::remote::install_engram(&choice, log, words);
    }
    if let Some(why) = engram_bin_problem(words) {
        return Err(why);
    }
    // Checked again here: the Engram may have changed since the offer.
    let (installed, source) = located_engram().ok_or_else(|| words.engram_not_installed.clone())?;
    upgradable(source, words)?;
    let real = dunce::canonicalize(&installed).unwrap_or(installed);
    let from_brew = real.components().any(|c| c.as_os_str() == "Cellar");
    match brew().filter(|_| from_brew && !cfg!(windows)) {
        Some(brew) => {
            let _ = output_of(&brew, &["trust", "gentleman-programming/tap"]);
            let mut command = pi_rpc::command(&brew);
            command.args(["upgrade", "gentleman-programming/tap/engram"]);
            log(words.engram_brew_updating.clone());
            run_logged(command, "brew upgrade", log, words)?;
        }
        None => fetch::install_engram_release(log, words)?,
    }
    refresh_paths();
    engram_version().ok_or_else(|| words.engram_updated_but_no_run.clone())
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

    /// Issue #1058: with no `ENGRAM_BIN` and nothing on the PATH, the Engram a
    /// self-contained Gentle Shell keeps in `<prefix>/runtime` (beside its
    /// `<prefix>/bin/gentle-shell`) is the one Setup checks; `ENGRAM_BIN` and
    /// the PATH still come first.
    #[test]
    fn gentle_shells_own_engram_is_found_off_the_path() {
        let prefix = std::env::temp_dir().join(format!("gsg-1058-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&prefix);
        let exe = if cfg!(windows) {
            "engram.exe"
        } else {
            "engram"
        };
        let runtime = prefix.join("runtime").join("engram-3.7.2");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::write(runtime.join(exe), "").unwrap();
        let launcher = || Some(prefix.join("bin").join("gentle-shell"));

        assert_eq!(
            locate_engram(None, || None, None, launcher),
            Some((runtime.join(exe), EngramSource::GentleShell))
        );
        let on_path = PathBuf::from("/usr/local/bin/engram");
        assert_eq!(
            locate_engram(None, || Some(on_path.clone()), None, launcher),
            Some((on_path, EngramSource::Path))
        );
        let bin = PathBuf::from("/opt/engram");
        assert_eq!(
            locate_engram(Some(bin.clone()), || None, None, launcher),
            Some((bin, EngramSource::Override))
        );
        assert_eq!(locate_engram(None, || None, None, || None), None);

        // The newest stable version with its binary wins, compared as numbers.
        let newer = prefix.join("runtime").join("engram-3.10.0");
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::write(newer.join(exe), "").unwrap();
        std::fs::create_dir_all(prefix.join("runtime").join("engram-4.0.0")).unwrap();
        assert_eq!(
            runtime_engram(&prefix.join("runtime")),
            Some(newer.join(exe))
        );
        assert_eq!(runtime_engram(&prefix.join("missing")), None);
        std::fs::remove_dir_all(&prefix).unwrap();
    }

    /// A copy Setup downloaded into the app's toolchain before it knew about
    /// Gentle Shell's own (that toolchain comes first on the PATH) yields to
    /// it, so a machine that already has one is fixed too. Engram elsewhere
    /// on the PATH still wins, and the old copy stays in use when Gentle
    /// Shell keeps none.
    #[test]
    fn the_apps_own_downloaded_engram_yields_to_gentle_shells() {
        let root = std::env::temp_dir().join(format!("gsg-1058-both-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe = if cfg!(windows) {
            "engram.exe"
        } else {
            "engram"
        };
        let prefix = root.join("gentle-shell");
        let runtime = prefix.join("runtime").join("engram-3.9.0");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::write(runtime.join(exe), "").unwrap();
        let own_bin = root.join("toolchain").join("bin");
        std::fs::create_dir_all(&own_bin).unwrap();
        let old = own_bin.join(exe);
        std::fs::write(&old, "").unwrap();
        let launcher = || Some(prefix.join("bin").join("gentle-shell"));

        assert_eq!(
            locate_engram(None, || Some(old.clone()), Some(own_bin.clone()), launcher),
            Some((runtime.join(exe), EngramSource::GentleShell)),
            "both exist: Gentle Shell's copy wins over the app's old download"
        );
        let elsewhere = root.join("usr-bin").join(exe);
        assert_eq!(
            locate_engram(
                None,
                || Some(elsewhere.clone()),
                Some(own_bin.clone()),
                launcher
            ),
            Some((elsewhere, EngramSource::Path)),
            "an Engram the user installed elsewhere still wins"
        );
        assert_eq!(
            locate_engram(None, || Some(old.clone()), Some(own_bin.clone()), || None),
            Some((old.clone(), EngramSource::Path)),
            "without Gentle Shell's copy the old one is still used"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Gentle Shell's own Engram is never installed or updated over, even when
    /// it is outdated: its installer updates it, and a second copy in the
    /// app's toolchain would win on the PATH.
    #[test]
    fn gentle_shells_own_engram_is_never_installed_over() {
        let words = Words::english();
        let check = |text: &str, source| engram_check(text, source, &words);
        assert_eq!(
            check("engram 3.7.2", EngramSource::GentleShell),
            (Status::Ok("engram 3.7.2".into()), Fix::None)
        );
        let (status, fix) = check("engram 2.0.0", EngramSource::GentleShell);
        assert!(matches!(status, Status::Outdated(_)));
        assert_eq!(fix, Fix::None);
        assert_eq!(check("engram 2.0.0", EngramSource::Path).1, Fix::Auto);
    }

    /// Gentle Shell's own Engram that doesn't answer `engram version` is a
    /// failure to repair through Gentle Shell, never an Install over it; an
    /// override or PATH copy that doesn't answer stays missing and installable.
    #[test]
    fn gentle_shells_own_engram_that_doesnt_answer_is_not_installed_over() {
        let words = Words::english();
        assert_eq!(
            engram_probed(None, EngramSource::GentleShell, &words),
            (
                Status::Failed(
                    "Gentle Shell's Engram didn't answer; reinstall or update Gentle Shell to repair it."
                        .into()
                ),
                Fix::None
            )
        );
        for source in [EngramSource::Path, EngramSource::Override] {
            assert_eq!(
                engram_probed(None, source, &words),
                (Status::Missing(words.not_installed.clone()), Fix::Auto)
            );
        }
        assert_eq!(
            engram_probed(Some("engram 2.0.0"), EngramSource::GentleShell, &words).1,
            Fix::None
        );
    }

    /// Updating rechecks where Engram comes from: Gentle Shell's own copy is
    /// left to Gentle Shell's installer.
    #[test]
    fn gentle_shells_own_engram_is_not_updated_by_setup() {
        let words = Words::english();
        assert_eq!(
            upgradable(EngramSource::GentleShell, &words),
            Err("This Engram comes with Gentle Shell; update Gentle Shell to update it.".into())
        );
        assert_eq!(upgradable(EngramSource::Path, &words), Ok(()));
        assert_eq!(upgradable(EngramSource::Override, &words), Ok(()));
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
