//! The Gentle Shell shipped inside the app: a `shell/` folder with its own
//! Node and `gentle-pi`, beside the program (Linux, Windows) or in the macOS
//! bundle's `Contents/Resources`; after an in-app update on Linux and
//! Windows, `shell-<version>/` beside the program, so the update never swaps
//! a payload running agents use. When present it is always the one used
//! (only `GENTLE_SHELL_BIN` overrides it), with homes of its own under the
//! app's data folder, never `~/.gentle-shell`.
//!
//! HOME (USERPROFILE) stays the user's, so the agent keeps their git and ssh
//! configuration: every other place its setup and gentle-ai would write
//! under it is moved to that home through its own variable
//! ([`EmbeddedInstall::env`]). npm keeps the user's settings: agents' commands
//! inherit that environment. The payload's own npm finds its prefix and cache
//! in its home through a builtin npmrc naming a variable of its own.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The version the app and `gentle-shell-server` share (the workspace's):
/// an update installs its payload beside them as `shell-<version>`.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `packaging/shell/build.sh` writes it last, with the versions inside: a
/// payload without it is incomplete.
const MARKER: &str = "payload.json";

/// The in-app updater extracts a release beside the program, on the same
/// volume, into `.shell-staging-<pid>` (`crates/app/src/features/app_update/
/// install.rs`), and removes it when done; one a crash left is stale.
const STAGING_PREFIX: &str = ".shell-staging-";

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

    /// The payload's npm global prefix, in its home (its builtin npmrc puts
    /// it in `GENTLE_SHELL_NPM_DIR`): tools a session installs with its
    /// `npm install -g` stay on its PATH.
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

    /// Its homes for Pi, gentle-pi and the launcher; gentle-ai's own state
    /// (`state.json`, `telemetry.json`, `backups/`; else `~/.gentle-ai`),
    /// its gentle-pi config folder (else `~/.pi/gentle-ai`) and no
    /// self-update; Gentle Tower's sessions folder (else
    /// `~/.gentle-shell/tower/sessions`); when it ships an Engram, the
    /// Engram it runs ([`Self::engram_for_launch`]: the shipped one, or the
    /// user's when newer) for gentle-ai (which would install one) and
    /// gentle-engram. Memory itself stays the user's Engram (its data
    /// folder and server).
    /// `PATH` = `path` (the app's PATH), then its Node's folder (for a
    /// computer without one), then the old global prefix's commands, last
    /// so they never shadow one the user already has. The rest of the app's
    /// environment is inherited.
    /// No `npm_config_*`: Pi's bash tool passes this environment to every
    /// command agents run, so `node`, `npm` and their prefix and cache in
    /// the user's projects stay the user's (S22). The payload's own npm (on a
    /// computer without one) keeps its prefix and cache (`npm-global`,
    /// `npm-cache`) in `GENTLE_SHELL_NPM_DIR`, its home ending in a
    /// separator, through the builtin npmrc `packaging/shell/build.sh`
    /// writes, so it never installs into `shell/` nor caches in `~/.npm`;
    /// another npm ignores it. Pi's own package installs pass `--prefix`
    /// themselves.
    pub(crate) fn env(&self, path: &OsStr) -> Vec<(String, OsString)> {
        self.env_with(path, self.engram_for_launch(path).as_deref())
    }

    /// [`Self::env`] naming `engram` as the Engram to run.
    fn env_with(&self, path: &OsStr, engram: Option<&Path>) -> Vec<(String, OsString)> {
        let homes = self.homes();
        let own = self.node.parent().map(Path::to_path_buf);
        let path = crate::launch::merge_dirs(
            std::env::split_paths(path)
                .chain(own)
                .chain([self.npm_global_bin()]),
        )
        .unwrap_or_else(|| path.to_os_string());
        let engram = engram.into_iter().flat_map(|engram| {
            ["GENTLE_AI_ENGRAM_BIN", "ENGRAM_BIN"]
                .map(|key| (key, engram.as_os_str().to_os_string()))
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
            // `<home>/`: the npmrc appends `npm-global` and `npm-cache`.
            ("GENTLE_SHELL_NPM_DIR", self.home.join("").into_os_string()),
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

// ── The Engram it runs (S15) ───────────────────────────────────────────────
//
// Setup and every tab start (in the app and in `gentle-shell-server`) choose
// through one function, [`EmbeddedInstall::resolve_engram_on`], on the PATH
// the child gets. A user's `engram` whose version isn't known yet is asked
// right there (`engram version`, up to [`PROBE_TIMEOUT`]), so the first tab
// start already runs the newer one: an older binary never opens a data
// folder a newer one migrated. The answer is kept per binary stamp, so that
// costs one short run per user binary build per process; a failed answer
// is kept [`MISS_KEPT`], so a hanging binary costs at most one timeout per
// minute. Starts resolving the same binary at once share one run
// ([`UserVersions`], single flight), waiting at most [`PROBE_WAIT`].

/// The Engram the embedded Shell runs: the one it ships, or the user's own
/// when that one is strictly newer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedEngram {
    pub path: PathBuf,
    /// `X.Y.Z` (no `v`); `None` when unknown.
    pub version: Option<String>,
    /// The one in `shell/engram/`.
    pub shipped: bool,
    /// The version of the user's Engram found, when it answered.
    pub user_version: Option<String>,
}

impl EmbeddedEngram {
    /// Whether the one that runs is at least as new as the user's (after
    /// an update: the release just installed); `None` when either version
    /// is unknown.
    pub fn at_least_users(&self) -> Option<bool> {
        let runs = self.version.as_deref()?;
        let user = self.user_version.as_deref()?;
        engram_core(runs)?;
        engram_core(user)?;
        Some(!user_engram_wins(Some(runs), Some(user)))
    }
}

/// The Engram the embedded Shell runs on the app's search PATH (what its
/// tab starts get), or `None` without an embedded Shell that ships one. It
/// may run `engram version` (up to [`PROBE_TIMEOUT`]): call it off the UI
/// thread.
pub fn embedded_engram() -> Option<EmbeddedEngram> {
    crate::launch::chosen_embedded_install()?.resolve_engram_on(&crate::launch::child_path())
}

/// The embedded Gentle Shell as a program a caller runs itself (music's
/// mood reading): its Node, its `gentle-shell.mjs` (the first argument)
/// and the environment of its launches ([`EmbeddedInstall::env`]: homes,
/// PATH, the Engram it runs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedLauncher {
    pub node: PathBuf,
    pub cli: PathBuf,
    pub env: Vec<(String, OsString)>,
}

/// [`EmbeddedLauncher`] of the embedded Gentle Shell on the app's search
/// PATH, or `None` when it isn't the one chosen. It never runs
/// `engram version` ([`EmbeddedInstall::launcher`]); the search PATH may
/// still be read from the login shell once: call it off the UI thread.
pub fn embedded_launcher() -> Option<EmbeddedLauncher> {
    Some(crate::launch::chosen_embedded_install()?.launcher(&crate::launch::child_path()))
}

/// How long `engram version` may take: a Go binary answers in milliseconds.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// How long a failed `engram version` is kept before asking again.
const MISS_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether the user's Engram (version `user`) runs instead of the shipped
/// one (`shipped`): only when both are known and it is strictly newer
/// (numerically; `1.2` = `1.2.0`, a prerelease counts as its release).
fn user_engram_wins(shipped: Option<&str>, user: Option<&str>) -> bool {
    match (shipped.and_then(engram_core), user.and_then(engram_core)) {
        (Some(mut shipped), Some(mut user)) => {
            let len = shipped.len().max(user.len());
            shipped.resize(len, 0);
            user.resize(len, 0);
            user > shipped
        }
        _ => false,
    }
}

fn engram_core(version: &str) -> Option<Vec<u64>> {
    version_core(version.strip_prefix('v').unwrap_or(version))
}

/// The version in `engram version`'s output (`engram 3.7.2`, maybe
/// `v3.7.2`, maybe an update notice after it): its first line's last word,
/// without a `v`, when it is a version (`1.2`, `1.2.3-rc.1` count). Setup
/// reads it too, keeping only a stable `X.Y.Z`.
pub fn engram_version_of(text: &str) -> Option<String> {
    let word = text.lines().next()?.split_whitespace().last()?;
    let version = word.strip_prefix('v').unwrap_or(word);
    engram_core(version).map(|_| version.to_string())
}

/// The shipped Engram's version, as `build.sh` recorded it in
/// [`MARKER`]: read, never run.
fn shipped_engram_version(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(MARKER)).ok()?;
    let payload: serde_json::Value = serde_json::from_str(&text).ok()?;
    payload["engram"].as_str().map(str::to_string)
}

/// The shipped Engram at `shipped` (version `shipped_version`), unless
/// `user` (the user's, `None` when not found; the shipped binary itself is
/// not one) answers `version_of` with a strictly newer version.
fn choose_engram(
    shipped: &Path,
    shipped_version: Option<String>,
    user: Option<PathBuf>,
    version_of: impl FnOnce(&Path) -> Option<String>,
) -> EmbeddedEngram {
    let same = |path: &Path| {
        let real = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        real(path) == real(shipped)
    };
    let mut user_version = None;
    if let Some(user) = user.filter(|user| !same(user)) {
        user_version = version_of(&user);
        if user_engram_wins(shipped_version.as_deref(), user_version.as_deref()) {
            return EmbeddedEngram {
                path: user,
                version: user_version.clone(),
                shipped: false,
                user_version,
            };
        }
    }
    EmbeddedEngram {
        path: shipped.to_path_buf(),
        version: shipped_version,
        shipped: true,
        user_version,
    }
}

/// How long a start waits for another start's `engram version` of the same
/// binary: past [`PROBE_TIMEOUT`] and its output's drain, with margin.
const PROBE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
/// How many user binaries [`UserVersions`] remembers.
const USER_VERSIONS_KEPT: usize = 16;

/// What is known of one user binary build.
enum Answer {
    /// A start is running its `engram version`: others wait for it.
    Probing,
    /// Its answer (`None`: none) and when it was asked.
    Known(Option<String>, std::time::Instant),
}

/// `engram version` per user binary, while its stamp (modification time
/// and size) is unchanged: a version for good, a miss for [`MISS_KEPT`].
/// Single flight: starts resolving the same binary build at once share
/// one run, waiting for it at most `wait`.
struct UserVersions {
    entries:
        std::sync::Mutex<std::collections::BTreeMap<PathBuf, (crate::file_cache::Stamp, Answer)>>,
    answered: std::sync::Condvar,
    wait: std::time::Duration,
}

static USER_VERSIONS: UserVersions = UserVersions::new(PROBE_WAIT);

impl UserVersions {
    const fn new(wait: std::time::Duration) -> Self {
        Self {
            entries: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            answered: std::sync::Condvar::new(),
            wait,
        }
    }

    /// The version kept for `path` while its stamp is unchanged, without
    /// running or waiting for anything: `None` when not known yet.
    fn known(&self, path: &Path) -> Option<String> {
        let stamp = crate::file_cache::Stamp::of(path)?;
        match self.lock().get(path) {
            Some((at_stamp, Answer::Known(version, _))) if *at_stamp == stamp => version.clone(),
            _ => None,
        }
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<
        '_,
        std::collections::BTreeMap<PathBuf, (crate::file_cache::Stamp, Answer)>,
    > {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `probe(path)` as kept (asked at `now` when it has to be asked), or
    /// the answer of the start already asking; `None` past `wait` for it.
    /// A binary that can't be stat'ed is not run. A binary replaced while
    /// it was asked answered for its old build: the new one is asked,
    /// within `wait`, else its version is unknown.
    fn version(
        &self,
        path: &Path,
        now: std::time::Instant,
        probe: impl Fn(&Path) -> Option<String>,
    ) -> Option<String> {
        let deadline = std::time::Instant::now() + self.wait;
        loop {
            // Stat before running, so a change mid-run is seen after it.
            let stamp = crate::file_cache::Stamp::of(path)?;
            let version = self.version_of_build(path, stamp, now, deadline, &probe);
            if crate::file_cache::Stamp::of(path) == Some(stamp) {
                return version;
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
        }
    }

    /// [`Self::version`] of the build of `path` with `stamp`, waiting for
    /// another start's run until `deadline`.
    fn version_of_build(
        &self,
        path: &Path,
        stamp: crate::file_cache::Stamp,
        now: std::time::Instant,
        deadline: std::time::Instant,
        probe: &impl Fn(&Path) -> Option<String>,
    ) -> Option<String> {
        let mut entries = self.lock();
        loop {
            match entries.get(path) {
                Some((at_stamp, Answer::Known(version, at)))
                    if *at_stamp == stamp
                        && (version.is_some()
                            || now.saturating_duration_since(*at) < MISS_KEPT) =>
                {
                    return version.clone();
                }
                Some((at_stamp, Answer::Probing)) if *at_stamp == stamp => {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return None;
                    }
                    entries = self
                        .answered
                        .wait_timeout(entries, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                _ => break,
            }
        }
        while entries.len() >= USER_VERSIONS_KEPT {
            let Some(old) = entries
                .iter()
                .find(|(_, (_, answer))| matches!(answer, Answer::Known(..)))
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            entries.remove(&old);
        }
        entries.insert(path.to_path_buf(), (stamp, Answer::Probing));
        drop(entries);
        let mut asking = Asking {
            cache: self,
            path,
            stamp,
            answer: None,
        };
        let version = probe(path);
        if version.is_none() {
            eprintln!(
                "{} didn't report its version: the embedded Gentle Shell runs the Engram it ships",
                path.display()
            );
        }
        asking.answer = Some((version.clone(), now));
        version
    }
}

/// One start's run of `engram version`: when it ends (or panics), its
/// answer replaces the `Probing` entry and the starts waiting are woken.
struct Asking<'a> {
    cache: &'a UserVersions,
    path: &'a Path,
    stamp: crate::file_cache::Stamp,
    answer: Option<(Option<String>, std::time::Instant)>,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        let mut entries = self.cache.lock();
        // Only its own entry: the binary may have been replaced meanwhile.
        if entries.get(self.path).is_some_and(|(stamp, answer)| {
            *stamp == self.stamp && matches!(answer, Answer::Probing)
        }) {
            match self.answer.take() {
                Some((version, at)) => {
                    entries.insert(
                        self.path.to_path_buf(),
                        (self.stamp, Answer::Known(version, at)),
                    );
                }
                None => {
                    entries.remove(self.path);
                }
            }
        }
        drop(entries);
        self.cache.answered.notify_all();
    }
}

/// [`UserVersions::version`] of the process-wide cache.
fn user_engram_version(
    path: &Path,
    now: std::time::Instant,
    probe: impl Fn(&Path) -> Option<String>,
) -> Option<String> {
    USER_VERSIONS.version(path, now, probe)
}

/// `<path> version`, given `timeout` to answer.
fn probe_engram_version(path: &Path, timeout: std::time::Duration) -> Option<String> {
    let mut command = crate::command(path);
    command
        .arg("version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let (succeeded, stdout) = crate::launch::output_within(&mut command, timeout)?;
    // A run that failed answered nothing, whatever it printed.
    succeeded.then(|| engram_version_of(&stdout)).flatten()
}

/// `engram` on `path` (a PATH value), in its order, searching only its
/// absolute folders: an empty or relative entry would resolve against
/// whatever folder is current.
fn engram_on(path: &OsStr) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .collect();
    let first = dirs.first()?.clone();
    let path = std::env::join_paths(dirs).ok()?;
    which::which_in("engram", Some(path), first).ok()
}

impl EmbeddedInstall {
    /// The Engram it runs for a child whose PATH is `path`: [`choose_engram`]
    /// with the user's `engram` on it, asked its version when not known
    /// ([`user_engram_version`]). Setup and every tab start go through here.
    fn resolve_engram_on(&self, path: &OsStr) -> Option<EmbeddedEngram> {
        let shipped = self.engram()?;
        Some(choose_engram(
            &shipped,
            shipped_engram_version(&self.root),
            engram_on(path),
            |user| {
                user_engram_version(user, std::time::Instant::now(), |user| {
                    probe_engram_version(user, PROBE_TIMEOUT)
                })
            },
        ))
    }

    /// The Engram a tab start whose child gets `path` as its PATH names
    /// ([`Self::resolve_engram_on`]): the app's toolchain folders come
    /// first on it, in the app and in `gentle-shell-server`.
    fn engram_for_launch(&self, path: &OsStr) -> Option<PathBuf> {
        self.resolve_engram_on(path).map(|chosen| chosen.path)
    }

    /// Itself as an [`EmbeddedLauncher`] for a child whose PATH is `path`.
    /// The Engram it names is [`choose_engram`]'s with the user's version
    /// as already known ([`UserVersions::known`]): never asked here, so a
    /// user Engram no tab start asked yet counts as unknown (the shipped
    /// one runs, as S15 does for an unknown version).
    pub(crate) fn launcher(&self, path: &OsStr) -> EmbeddedLauncher {
        let engram = self.engram().map(|shipped| {
            choose_engram(
                &shipped,
                shipped_engram_version(&self.root),
                engram_on(path),
                |user| USER_VERSIONS.known(user),
            )
            .path
        });
        EmbeddedLauncher {
            node: self.node(),
            cli: self.cli(),
            env: self.env_with(path, engram.as_deref()),
        }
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

/// [`install`] for the program at `exe`: the payload [`payload_root`] finds
/// for this version, with its Engram (`engram/engram[.exe]`) when it ships
/// one.
fn install_at(
    exe: &Path,
    home: impl FnOnce() -> Option<PathBuf>,
    windows: bool,
    macos: bool,
) -> Option<EmbeddedInstall> {
    let (root, node) = payload_root(exe, VERSION, windows, macos)?;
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

/// The payload version `version` of the program at `exe` runs, and its
/// Node: `<exe dir>/shell-<version>` (what the in-app updater installs on
/// Linux and Windows), then `<exe dir>/shell` (what the installers and
/// archives ship), then on macOS `<exe dir>/../Resources/shell`
/// (`Contents/MacOS` → `Contents/Resources`). Only a complete one counts.
fn payload_root(
    exe: &Path,
    version: &str,
    windows: bool,
    macos: bool,
) -> Option<(PathBuf, PathBuf)> {
    let dir = exe.parent()?;
    let mut candidates = vec![dir.join(versioned(version)), dir.join("shell")];
    if macos && let Some(contents) = dir.parent() {
        candidates.push(contents.join("Resources").join("shell"));
    }
    candidates
        .into_iter()
        .find_map(|root| complete(&root, windows).map(|node| (root, node)))
}

/// `shell-<version>`.
fn versioned(version: &str) -> String {
    format!("shell-{version}")
}

/// The Node of the payload at `root` when it is complete: its Node
/// (`node/bin/node`, or `node/node.exe` on Windows), `gentle-shell.mjs` and
/// [`MARKER`], which `build.sh` writes last, so a payload partly copied or
/// partly deleted is never launched.
fn complete(root: &Path, windows: bool) -> Option<PathBuf> {
    let node = if windows {
        root.join("node").join("node.exe")
    } else {
        root.join("node").join("bin").join("node")
    };
    let cli = root
        .join("node_modules")
        .join("gentle-pi")
        .join("bin")
        .join("gentle-shell.mjs");
    (node.is_file() && cli.is_file() && root.join(MARKER).is_file()).then_some(node)
}

/// Removes, best-effort, the payloads beside this program that its version
/// no longer runs. `gentle-shell-server` calls it once it serves: the
/// previous server, whose agents may have run them, has stopped by then.
/// A removal that fails (a file still open, e.g. a detached Engram on
/// Windows) is logged and retried at the next start.
pub fn remove_stale_payloads() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    remove_stale_payloads_at(&exe, VERSION, cfg!(windows), cfg!(target_os = "macos"));
}

/// [`remove_stale_payloads`] for the program at `exe`, at `version`: beside
/// it, `shell/` once `shell-<version>` is the payload in use, the
/// `shell-<v>` folders of a lower version (never a newer or unreadable
/// one: a newer app may share the folder), both only when they look like a
/// payload ([`looks_like_payload`]), and the updater's staging folders
/// ([`STAGING_PREFIX`], with something extracted into them) untouched for
/// over [`STALE_STAGING`] (a running update's is fresh); on macOS, the
/// previous bundles an update kept beside this one (`.<name>.app.old-<pid>`,
/// with a real `Contents/MacOS`), swapped out over [`STALE_STAGING`] ago. Never the payload this version runs,
/// links, files, or other folders, and nothing at all when it runs no
/// payload. Returns what it removed.
fn remove_stale_payloads_at(exe: &Path, version: &str, windows: bool, macos: bool) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    // A program that ships no payload (the standalone server in
    // `~/.local/bin`) owns none of the folders beside it.
    let Some(in_use) = payload_root(exe, version, windows, macos).map(|(root, _)| root) else {
        return Vec::new();
    };
    let own = dir.join(versioned(version));
    let own_in_use = in_use == own;
    let running = version_core(version);
    let stale_here = folders_in(dir).filter(|(name, path)| {
        if name == "shell" {
            own_in_use && looks_like_payload(path)
        } else if let Some(other) = name.strip_prefix("shell-") {
            let lower = matches!(
                (version_core(other), &running),
                (Some(other), Some(running)) if other < *running
            );
            lower && looks_like_payload(path)
        } else {
            // Something was extracted into it (a real folder inside).
            name.starts_with(STAGING_PREFIX)
                && folders_in(path).next().is_some()
                && untouched_for(path, STALE_STAGING)
        }
    });
    let old_bundles = macos
        .then(|| bundle_of(exe))
        .flatten()
        .and_then(|bundle| {
            let name = bundle.file_name()?.to_string_lossy().into_owned();
            let prefix = format!(".{name}.old-");
            let parent = bundle.parent()?.to_path_buf();
            // A bundle (`Contents/MacOS` a real folder) the update swapped
            // out over an hour ago (`swap_dir` stamps it then).
            Some(folders_in(&parent).filter(move |(name, path)| {
                name.starts_with(&prefix)
                    && is_real_dir(&path.join("Contents").join("MacOS"))
                    && untouched_for(path, STALE_STAGING)
            }))
        })
        .into_iter()
        .flatten();
    stale_here
        .chain(old_bundles)
        .map(|(_, path)| path)
        .filter(|path| *path != in_use && remove_payload(path))
        .collect()
}

/// How long a staging folder, or a macOS bundle an update swapped out, stays
/// untouched before it counts as left over rather than in use.
const STALE_STAGING: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The numeric core of a version (`0.1.31`, `1.2.0-beta.1` → `[1, 2, 0]`),
/// padded so `1.2` equals `1.2.0`; `None` when it isn't dotted numbers.
fn version_core(version: &str) -> Option<Vec<u64>> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core
        .split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect::<Option<Vec<u64>>>()?;
    while parts.len() < 3 {
        parts.push(0);
    }
    Some(parts)
}

/// A payload, or what a removal cut short left of one, by a file only a
/// payload holds, the signal the Windows installer uses too (`IsPayload`,
/// packaging/windows/installer.iss): its [`MARKER`] naming gentle-pi
/// ([`remove_payload`] deletes it last), its Node (`node/bin/node`, or
/// `node/node.exe`) or gentle-pi's `package.json`, each a regular file in
/// real folders (never through a link). A `node/` or `gentle-pi/` folder
/// alone is not enough.
fn looks_like_payload(path: &Path) -> bool {
    let marker = real_file(path, &[MARKER])
        && std::fs::read(path.join(MARKER))
            .is_ok_and(|text| text.windows(11).any(|w| w == b"\"gentle-pi\""));
    marker
        || real_file(path, &["node", "bin", "node"])
        || real_file(path, &["node", "node.exe"])
        || real_file(path, &["node_modules", "gentle-pi", "package.json"])
}

/// Whether `root/<parts>` is a regular file and every folder on the way a
/// real one (no link followed).
fn real_file(root: &Path, parts: &[&str]) -> bool {
    let Some((file, dirs)) = parts.split_last() else {
        return false;
    };
    let mut path = root.to_path_buf();
    for dir in dirs {
        path.push(dir);
        if !is_real_dir(&path) {
            return false;
        }
    }
    std::fs::symlink_metadata(path.join(file)).is_ok_and(|meta| meta.is_file())
}

/// A folder, not a link to one.
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Whether `path` was last modified longer than `age` ago (unreadable: no).
fn untouched_for(path: &Path, age: std::time::Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|elapsed| elapsed > age)
}

/// The folders (not links or files) in `dir`, by name.
fn folders_in(dir: &Path) -> impl Iterator<Item = (String, PathBuf)> + use<> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
}

/// `…/X.app/Contents/MacOS/<exe>` → `…/X.app`.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// Removes `path` as the Windows installer does (`RemovePayload`): its
/// launcher first, so whatever a removal cut short leaves never starts (a
/// launcher that is there but can't go stops the removal right there, so
/// a payload that still starts is never left without its files); then
/// everything but its [`MARKER`] (links removed, never followed); and
/// the marker and the folder last, only once nothing else is left, so a
/// folder a running program kept still carries it and the next start (or
/// the installer) recognizes it ([`looks_like_payload`]). The launcher goes
/// only through real folders: where one on the way is a link, what it
/// reaches is not the payload's (the link goes with the rest). A folder it
/// can't list, or an entry it can't read, is a failure too. Logs a failure
/// instead of returning it; true when `path` is gone.
fn remove_payload(path: &Path) -> bool {
    let bin =
        ["node_modules", "gentle-pi", "bin"]
            .iter()
            .try_fold(path.to_path_buf(), |dir, part| {
                let dir = dir.join(part);
                is_real_dir(&dir).then_some(dir)
            });
    let mut failed = None;
    if let Some(bin) = bin
        && let Err(error) = std::fs::remove_file(bin.join("gentle-shell.mjs"))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!(
            "could not remove the old Gentle Shell payload {}: {error} (it stays whole, so the next start tries again)",
            path.display()
        );
        return false;
    }
    let entries = std::fs::read_dir(path)
        .map_err(|error| failed = Some(error))
        .into_iter()
        .flatten();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                failed.get_or_insert(error);
                continue;
            }
        };
        if entry.file_name() == MARKER {
            continue;
        }
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(entry.path()),
            // A link (on Windows a folder link or junction needs remove_dir).
            _ => std::fs::remove_file(entry.path())
                .or_else(|error| std::fs::remove_dir(entry.path()).map_err(|_| error)),
        };
        if let Err(error) = removed {
            failed.get_or_insert(error);
        }
    }
    let removed = match failed {
        Some(error) => Err(error),
        None => match std::fs::remove_file(path.join(MARKER)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => std::fs::remove_dir(path),
        },
    };
    match removed {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "could not remove the old Gentle Shell payload {}: {error} (its payload.json stays, so the next start removes the rest)",
                path.display()
            );
            false
        }
    }
}

/// `<app data dir>/shell` ([`crate::data_dir::app`]).
fn home() -> Option<PathBuf> {
    crate::data_dir::app().map(|app| app.join("shell"))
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

    /// A complete `shell/` at `root`, its Node laid out for `windows` or not,
    /// with the marker `build.sh` writes last.
    fn payload(root: &Path, windows: bool) -> PathBuf {
        let node = if windows {
            root.join("node").join("node.exe")
        } else {
            root.join("node").join("bin").join("node")
        };
        touch(&node);
        touch(&cli_of(root));
        touch(&root.join("node_modules/gentle-pi/package.json"));
        std::fs::write(root.join("payload.json"), MARKER_TEXT).unwrap();
        node
    }

    /// What `build.sh` writes in `payload.json`.
    const MARKER_TEXT: &str = "{\n  \"node\": \"24.21.0\",\n  \"gentle-pi\": \"5.1.0\",\n  \"pi\": \"1.6.0\",\n  \"engram\": \"3.7.2\"\n}\n";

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

    /// S12: a `shell/` without `payload.json` is partly copied or partly
    /// deleted, never launched.
    #[test]
    fn a_payload_without_its_marker_is_ignored() {
        let dir = scratch("marker");
        let exe = dir.0.join("gentle-shell-gpui");
        let root = dir.0.join("shell");
        payload(&root, false);
        assert!(install_at(&exe, home, false, false).is_some());
        std::fs::remove_file(root.join("payload.json")).unwrap();
        assert_eq!(install_at(&exe, home, false, false), None);
    }

    /// S11: the payload an update installed for this version, `shell-<version>`,
    /// wins over `shell/`; an incomplete one is ignored.
    #[test]
    fn this_versions_payload_wins_over_shell() {
        let dir = scratch("versioned");
        let exe = dir.0.join("gentle-shell-gpui");
        let shell = dir.0.join("shell");
        payload(&shell, false);
        let own = dir.0.join(format!("shell-{VERSION}"));
        payload(&own, false);
        payload(&dir.0.join("shell-0.0.1"), false);
        assert_eq!(install_at(&exe, home, false, false).unwrap().root(), own);
        std::fs::remove_file(own.join("payload.json")).unwrap();
        assert_eq!(install_at(&exe, home, false, false).unwrap().root(), shell);
        // The macOS bundle's Resources come after both.
        let contents = dir.0.join("Gentle Shell.app").join("Contents");
        let mac_exe = contents.join("MacOS").join("gentle-shell-gpui");
        payload(&contents.join("Resources").join("shell"), false);
        let mac_own = contents.join("MacOS").join(format!("shell-{VERSION}"));
        payload(&mac_own, false);
        assert_eq!(
            install_at(&mac_exe, home, false, true).unwrap().root(),
            mac_own
        );
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Sets the modification time of `path` to `ago` before now.
    /// A folder is opened for its times like a file on Unix; Windows opens
    /// one only with `FILE_FLAG_BACKUP_SEMANTICS`, for
    /// `FILE_WRITE_ATTRIBUTES`.
    fn age(path: &Path, ago: std::time::Duration) {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            options
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        let file = options.open(path).unwrap();
        file.set_modified(std::time::SystemTime::now() - ago)
            .unwrap();
    }

    const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);

    /// S11: once `shell-<own version>` is in use, `shell/`, older versions'
    /// payloads and the updater's staging folders older than an hour go;
    /// files, and folders that are not payloads, stay.
    #[test]
    fn stale_payloads_beside_the_program_are_removed() {
        let dir = scratch("stale");
        let exe = dir.0.join("gentle-shell-gpui");
        touch(&exe);
        payload(&dir.0.join("shell"), false);
        payload(&dir.0.join("shell-1.2.3"), false);
        payload(&dir.0.join("shell-1.9.0-beta.1"), false);
        let staging = dir.0.join(".shell-staging-42");
        payload(&staging, false);
        age(&staging, 2 * HOUR);
        std::fs::create_dir_all(dir.0.join("shell-completions")).unwrap();
        touch(&dir.0.join("shell-1.0.0.txt"));
        payload(&dir.0.join("shell-2.0.0"), false);
        let removed = remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(removed.len(), 4, "{removed:?}");
        assert_eq!(
            names_in(&dir.0),
            [
                "gentle-shell-gpui",
                "shell-1.0.0.txt",
                "shell-2.0.0",
                "shell-completions"
            ]
        );
        assert_eq!(
            payload_root(&exe, "2.0.0", false, false).unwrap().0,
            dir.0.join("shell-2.0.0")
        );
        // Nothing more to do the next time.
        assert!(remove_stale_payloads_at(&exe, "2.0.0", false, false).is_empty());
    }

    /// D2: versions compare numerically, and only lower ones go: with
    /// 0.1.3 running, 0.1.31 is newer and stays.
    #[test]
    fn only_lower_versions_are_removed() {
        let dir = scratch("lower");
        let exe = dir.0.join("gentle-shell-gpui");
        for name in [
            "shell",
            "shell-0.1.3",
            "shell-0.1.31",
            "shell-9.0.0",
            "shell-x.y",
        ] {
            payload(&dir.0.join(name), false);
        }
        remove_stale_payloads_at(&exe, "0.1.3", false, false);
        assert_eq!(
            names_in(&dir.0),
            ["shell-0.1.3", "shell-0.1.31", "shell-9.0.0", "shell-x.y"]
        );
        // Running 0.1.31 without its own payload: `shell/` is in use and
        // stays; the lower 0.1.3 goes.
        let dir = scratch("lower-shell-in-use");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell"), false);
        payload(&dir.0.join("shell-0.1.3"), false);
        remove_stale_payloads_at(&exe, "0.1.31", false, false);
        assert!(dir.0.join("shell").join("payload.json").is_file());
        assert_eq!(names_in(&dir.0), ["shell"]);
        // An own version that doesn't parse removes no version.
        let dir = scratch("lower-unparsed");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-0.1.3"), false);
        remove_stale_payloads_at(&exe, "dev", false, false);
        assert_eq!(names_in(&dir.0), ["shell-0.1.3"]);
    }

    /// D4, S20: a folder is a payload by the files only one holds, the
    /// signal the Windows installer uses too (`IsPayload`): `payload.json`
    /// naming gentle-pi, its Node (`node/bin/node`, `node/node.exe`) or
    /// gentle-pi's `package.json`, each a regular file in real folders. So
    /// what a removal cut short left still counts, and a folder that only
    /// resembles one (a `node/` or `gentle-pi/` folder of something else, a
    /// link where the file goes, another `payload.json`) stays.
    #[test]
    fn folders_that_are_not_payloads_are_kept() {
        let dir = scratch("not-payload");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        touch(&dir.0.join("shell-1.0.0").join("notes.txt"));
        touch(&dir.0.join("shell").join("notes.txt"));
        touch(&dir.0.join("shell-1.0.1").join("node").join("mine.txt"));
        touch(&dir.0.join("shell-1.0.2/node_modules/gentle-pi/README.md"));
        std::fs::create_dir_all(dir.0.join("shell-1.0.3/node/node.exe")).unwrap();
        touch(&dir.0.join("shell-1.0.4/notes.txt"));
        std::fs::write(
            dir.0.join("shell-1.0.4/payload.json"),
            r#"{"name":"other"}"#,
        )
        .unwrap();
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        let kept = [
            "shell",
            "shell-1.0.0",
            "shell-1.0.1",
            "shell-1.0.2",
            "shell-1.0.3",
            "shell-1.0.4",
            "shell-2.0.0",
        ];
        assert_eq!(names_in(&dir.0), kept);
        // What a removal cut short leaves: any one of those files.
        touch(&dir.0.join("shell-1.1.0/engram/engram"));
        std::fs::write(dir.0.join("shell-1.1.0/payload.json"), MARKER_TEXT).unwrap();
        touch(&dir.0.join("shell-1.1.1/node/bin/node"));
        touch(&dir.0.join("shell-1.1.2/node/node.exe"));
        touch(
            &dir.0
                .join("shell-1.1.3/node_modules/gentle-pi/package.json"),
        );
        touch(&dir.0.join("shell-1.1.3/node_modules/gentle-pi/lib/x.js"));
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(names_in(&dir.0), kept);
    }

    /// S20: a link where a payload's file goes is not that file.
    #[cfg(unix)]
    #[test]
    fn a_linked_node_does_not_make_a_payload() {
        let dir = scratch("linked-node");
        let outside = scratch("linked-node-outside");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        touch(&outside.0.join("bin").join("node"));
        std::fs::create_dir_all(dir.0.join("shell-1.0.0")).unwrap();
        std::os::unix::fs::symlink(&outside.0, dir.0.join("shell-1.0.0").join("node")).unwrap();
        touch(&dir.0.join("shell-1.0.1/node/bin/real"));
        std::os::unix::fs::symlink(
            outside.0.join("bin/node"),
            dir.0.join("shell-1.0.1/node/bin/node"),
        )
        .unwrap();
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(
            names_in(&dir.0),
            ["shell-1.0.0", "shell-1.0.1", "shell-2.0.0"]
        );
        assert!(outside.0.join("bin/node").is_file());
    }

    /// S20: a removal cut short (a file still in use) leaves a folder
    /// nothing launches (its `gentle-shell.mjs` goes first) that still
    /// carries its `payload.json` (which goes last), so the next start, or
    /// the Windows installer, recognizes and removes it.
    #[cfg(unix)]
    #[test]
    fn a_removal_cut_short_keeps_its_marker() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("cut-short");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        let old = dir.0.join("shell-1.0.0");
        payload(&old, false);
        touch(&old.join("engram").join("engram"));
        let engram = old.join("engram");
        std::fs::set_permissions(&engram, std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::remove_file(engram.join("engram")).is_ok() {
            eprintln!("skipped: running as root, a read-only folder's files can go");
            return;
        }
        let removed = remove_stale_payloads_at(&exe, "2.0.0", false, false);
        let marker = std::fs::read_to_string(old.join("payload.json"));
        let launcher = cli_of(&old).exists();
        std::fs::set_permissions(&engram, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(removed.is_empty(), "{removed:?}");
        assert_eq!(marker.unwrap(), MARKER_TEXT);
        assert!(!launcher, "nothing left can start");
        assert_eq!(
            payload_root(&exe, "2.0.0", false, false).unwrap().0,
            dir.0.join("shell-2.0.0")
        );
        // The file free again: the next start removes the rest.
        assert_eq!(remove_stale_payloads_at(&exe, "2.0.0", false, false), [old]);
        assert_eq!(names_in(&dir.0), ["shell-2.0.0"]);
    }

    /// R3-001: the launcher removed first is only removed through real
    /// folders: where `node_modules`, `gentle-pi` or `bin` is a link, the
    /// `gentle-shell.mjs` it reaches is not the payload's and stays (the
    /// link itself goes with the rest).
    #[cfg(unix)]
    #[test]
    fn the_launcher_is_never_removed_through_a_link() {
        let parts = ["node_modules", "gentle-pi", "bin"];
        for linked in 1..=parts.len() {
            let dir = scratch(&format!("launcher-link-{linked}"));
            let outside = scratch(&format!("launcher-link-{linked}-outside"));
            let exe = dir.0.join("gentle-shell-gpui");
            payload(&dir.0.join("shell-2.0.0"), false);
            let old = dir.0.join("shell-1.0.0");
            payload(&old, false);
            // The link where the `linked`-th folder goes, naming an outside
            // folder laid out like the rest of the way.
            let at = parts[..linked]
                .iter()
                .fold(old.clone(), |path, part| path.join(part));
            std::fs::remove_dir_all(&at).unwrap();
            let target = outside.0.join("target");
            let theirs = parts[linked..]
                .iter()
                .fold(target.clone(), |path, part| path.join(part))
                .join("gentle-shell.mjs");
            touch(&theirs);
            std::os::unix::fs::symlink(&target, &at).unwrap();
            assert!(cli_of(&old).is_file(), "reached through the link");

            assert_eq!(remove_stale_payloads_at(&exe, "2.0.0", false, false), [old]);

            assert!(theirs.is_file(), "{linked}: the linked file stays");
            assert_eq!(names_in(&dir.0), ["shell-2.0.0"]);
        }
    }

    /// R3-002: a payload folder that can't be listed (or an entry that can't
    /// be read) counts as a failed removal: its `payload.json` stays, so the
    /// next start, or the installer, still recognizes and removes it.
    #[cfg(unix)]
    #[test]
    fn an_unlistable_payload_keeps_its_marker() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("unlistable");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        let old = dir.0.join("shell-1.0.0");
        payload(&old, false);
        // Its files can be reached and removed, but it can't be listed.
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o300)).unwrap();
        if std::fs::read_dir(&old).is_ok() {
            std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
            eprintln!("skipped: running as root, an unreadable folder can be listed");
            return;
        }
        let removed = remove_stale_payloads_at(&exe, "2.0.0", false, false);
        let marker = std::fs::read_to_string(old.join("payload.json"));
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(removed.is_empty(), "{removed:?}");
        assert_eq!(marker.unwrap(), MARKER_TEXT);
        // Listable again: the next start removes the rest.
        assert_eq!(remove_stale_payloads_at(&exe, "2.0.0", false, false), [old]);
        assert_eq!(names_in(&dir.0), ["shell-2.0.0"]);
    }

    /// D4: a staging folder an update is filling right now is fresh and
    /// stays; one older than an hour was left by a crash and goes.
    #[test]
    fn only_stale_staging_folders_are_removed() {
        let dir = scratch("staging");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        let fresh = dir.0.join(".shell-staging-1");
        let old = dir.0.join(".shell-staging-2");
        let empty = dir.0.join(".shell-staging-3");
        touch(
            &fresh
                .join("gentle-shell-gpui-2.0.0")
                .join("gentle-shell-gpui"),
        );
        touch(
            &old.join("gentle-shell-gpui-2.0.0")
                .join("gentle-shell-gpui"),
        );
        // Nothing was extracted into it (only a file): not a staging folder.
        touch(&empty.join("gentle-shell-gpui"));
        age(&old, 2 * HOUR);
        age(&empty, 2 * HOUR);
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(
            names_in(&dir.0),
            [".shell-staging-1", ".shell-staging-3", "shell-2.0.0"]
        );
    }

    /// D2: links named like payloads are never followed into what they
    /// point at.
    #[cfg(unix)]
    #[test]
    fn linked_payloads_are_left_alone() {
        let dir = scratch("links");
        let outside = scratch("links-outside");
        let exe = dir.0.join("gentle-shell-gpui");
        for (name, version) in [("a", "2.0.0"), ("b", "1.0.0")] {
            payload(&outside.0.join(name), false);
            std::os::unix::fs::symlink(
                outside.0.join(name),
                dir.0.join(format!("shell-{version}")),
            )
            .unwrap();
        }
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        remove_stale_payloads_at(&exe, "3.0.0", false, false);
        for name in ["a", "b"] {
            assert!(
                outside.0.join(name).join("payload.json").is_file(),
                "{name}"
            );
            assert!(outside.0.join(name).join("node").is_dir(), "{name}");
        }
    }

    /// S11: the payload this version runs is never removed: `shell/` stays
    /// while its own `shell-<version>` is missing or incomplete.
    #[test]
    fn the_payload_in_use_is_kept() {
        let dir = scratch("in-use");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell"), false);
        payload(&dir.0.join("shell-1.0.0"), false);
        let own = dir.0.join("shell-2.0.0");
        payload(&own, false);
        std::fs::remove_file(own.join("payload.json")).unwrap();
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(names_in(&dir.0), ["shell", "shell-2.0.0"]);
        assert_eq!(
            payload_root(&exe, "2.0.0", false, false).unwrap().0,
            dir.0.join("shell")
        );
        // Without any payload there is nothing to do, and no failure.
        let empty = scratch("in-use-empty");
        assert!(
            remove_stale_payloads_at(&empty.0.join("gentle-shell-gpui"), "2.0.0", false, false)
                .is_empty()
        );
        assert!(remove_stale_payloads_at(Path::new("/"), "2.0.0", false, false).is_empty());
    }

    /// S25: a program that ships no payload (the standalone server in
    /// `~/.local/bin`) removes nothing beside it, however payload-shaped:
    /// those folders are not its own.
    #[test]
    fn a_program_without_a_payload_removes_nothing() {
        let dir = scratch("no-payload");
        let exe = dir.0.join("gentle-shell-server");
        touch(&exe);
        payload(&dir.0.join("shell"), false);
        std::fs::remove_file(dir.0.join("shell").join("payload.json")).unwrap();
        payload(&dir.0.join("shell-1.0.0"), false);
        let staging = dir.0.join(".shell-staging-42");
        payload(&staging, false);
        age(&staging, 2 * HOUR);
        assert_eq!(payload_root(&exe, "2.0.0", false, false), None);
        assert!(remove_stale_payloads_at(&exe, "2.0.0", false, false).is_empty());
        assert_eq!(
            names_in(&dir.0),
            [
                ".shell-staging-42",
                "gentle-shell-server",
                "shell",
                "shell-1.0.0"
            ]
        );
    }

    /// S11: on macOS the bundle an update replaced stays beside the new one
    /// as `.<name>.old-<pid>` until the server's next start removes it.
    #[test]
    fn the_previous_mac_bundle_is_removed() {
        let dir = scratch("mac-old");
        let app = dir.0.join("Gentle Shell.app");
        let exe = app
            .join("Contents")
            .join("MacOS")
            .join("gentle-shell-server");
        touch(&exe);
        payload(&app.join("Contents").join("Resources").join("shell"), false);
        // Bundles an update kept: one swapped over an hour ago, one just
        // now (its old server may still be stopping), and one without
        // `Contents/MacOS` (not a bundle).
        let backup = |pid: u32, macos: bool| {
            let backup = dir.0.join(format!(".Gentle Shell.app.old-{pid}"));
            let contents = backup.join("Contents");
            payload(&contents.join("Resources").join("shell"), false);
            if macos {
                touch(&contents.join("MacOS").join("gentle-shell-server"));
            }
            backup
        };
        let stale = backup(77, true);
        let fresh = backup(78, true);
        let shapeless = backup(79, false);
        age(&stale, 2 * HOUR);
        age(&shapeless, 2 * HOUR);
        std::fs::create_dir_all(dir.0.join("Other.app")).unwrap();
        std::fs::create_dir_all(dir.0.join(".Other.app.old-77")).unwrap();
        // Outside a bundle, or off macOS, the folder beside it is left alone.
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert!(stale.exists());
        let removed = remove_stale_payloads_at(&exe, "2.0.0", false, true);
        assert_eq!(removed, [stale]);
        assert_eq!(
            names_in(&dir.0),
            [
                ".Gentle Shell.app.old-78",
                ".Gentle Shell.app.old-79",
                ".Other.app.old-77",
                "Gentle Shell.app",
                "Other.app"
            ]
        );
        assert!(fresh.exists() && shapeless.exists());
        assert!(install_at(&exe, home, false, true).is_some());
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
            ("GENTLE_TOWER_HOME", home.join("tower").join("sessions")),
        ] {
            assert_eq!(env_of(&env, key), Some(path), "{key}");
        }
        // S22: what the payload's npm reads through its builtin npmrc
        // (packaging/shell/build.sh: `~/${GENTLE_SHELL_NPM_DIR?}npm-global`,
        // likewise `npm-cache`), so its global installs and cache stay in its
        // home, never inside `shell/` or in `~/.npm`: the home, ending in a
        // separator.
        let npm_dir = env_of(&env, "GENTLE_SHELL_NPM_DIR").unwrap();
        assert_eq!(npm_dir, home);
        let text = npm_dir.to_string_lossy();
        assert!(text.ends_with(std::path::MAIN_SEPARATOR), "{text}");
        assert_eq!(
            PathBuf::from(format!("{text}npm-global")),
            home.join("npm-global")
        );
        assert_eq!(env_of(&env, "GENTLE_SHELL_NPM_PREFIX"), None);
        assert_eq!(env_of(&env, "GENTLE_SHELL_NPM_CACHE"), None);
        // S22: npm's settings would reach every command agents run (Pi's
        // bash tool passes its environment on): the user's npm keeps the
        // user's prefix and cache.
        for (key, _) in &env {
            assert!(
                !key.to_ascii_lowercase().starts_with("npm_config_"),
                "{key}"
            );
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

    /// S22: the user's PATH comes first, so `node` and `npm` in their
    /// projects are their own; its Node only after it (for a computer
    /// without one), then the commands an earlier `npm install -g` put in
    /// its old global prefix, last so they never shadow the user's tools.
    #[test]
    fn its_node_comes_after_the_users_path() {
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
                PathBuf::from("/usr/bin"),
                found.node().parent().unwrap().to_path_buf(),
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

    /// S15: the user's Engram runs only when strictly newer than the
    /// shipped one; equal, older, unknown or no user Engram keeps the
    /// shipped one, and so does a shipped one of unknown version.
    #[test]
    fn the_users_engram_wins_only_when_newer() {
        let wins = |shipped: Option<&str>, user: Option<&str>| user_engram_wins(shipped, user);
        assert!(wins(Some("3.7.2"), Some("3.8.0")), "newer");
        assert!(wins(Some("3.7.2"), Some("v3.7.10")), "numeric, with a v");
        assert!(wins(Some("3.7"), Some("3.7.1")), "padded");
        assert!(!wins(Some("3.7.2"), Some("3.7.2")), "equal");
        assert!(!wins(Some("3.7.2"), Some("v3.7.2")), "equal, with a v");
        assert!(!wins(Some("3.7.2"), Some("3.7.2.0")), "equal, longer");
        assert!(!wins(Some("3.7.2"), Some("3.7.1")), "older");
        assert!(!wins(Some("3.7.2"), None), "none");
        assert!(!wins(Some("3.7.2"), Some("dev")), "unknown");
        assert!(!wins(Some("3.7.2"), Some("")), "empty");
        // A prerelease of the shipped version is not newer.
        assert!(!wins(Some("3.8.0"), Some("3.8.0-rc.1")));
        assert!(!wins(None, Some("9.0.0")), "shipped unknown");
        assert!(!wins(Some("x"), Some("9.0.0")), "shipped unreadable");
    }

    /// `engram version` / `engram --version` print `engram 3.7.2`, maybe
    /// `v3.7.2`, maybe an update notice after it.
    #[test]
    fn the_engram_version_is_its_first_lines_last_word() {
        assert_eq!(
            engram_version_of("engram 3.7.2\n").as_deref(),
            Some("3.7.2")
        );
        assert_eq!(
            engram_version_of("engram v3.8.0\nUpdate available: 3.8.0 -> 3.9.0").as_deref(),
            Some("3.8.0")
        );
        assert_eq!(engram_version_of("engram dev"), None);
        assert_eq!(engram_version_of(""), None);
    }

    /// S12, S15: the shipped Engram's version is read from `payload.json`,
    /// never by running it.
    #[test]
    fn the_shipped_version_comes_from_the_payload() {
        let dir = scratch("shipped-version");
        let root = dir.0.join("shell");
        payload(&root, false);
        std::fs::write(root.join("payload.json"), "").unwrap();
        assert_eq!(shipped_engram_version(&root), None, "empty marker");
        std::fs::write(
            root.join("payload.json"),
            r#"{"node":"22.1.0","gentle-pi":"1.0.0","pi":"0.9.0","engram":"3.7.2"}"#,
        )
        .unwrap();
        assert_eq!(shipped_engram_version(&root).as_deref(), Some("3.7.2"));
        std::fs::write(root.join("payload.json"), r#"{"engram":3}"#).unwrap();
        assert_eq!(shipped_engram_version(&root), None, "not a string");
        std::fs::write(root.join("payload.json"), r#"{"node":"22"}"#).unwrap();
        assert_eq!(shipped_engram_version(&root), None, "no engram");
    }

    /// S15: the choice between the shipped Engram and the user's; the
    /// shipped binary itself found on the PATH is not the user's, and is
    /// never run for its version. The user's version is kept either way.
    #[test]
    fn the_engram_to_run_is_the_newer_one() {
        let shipped = PathBuf::from("/app/shell/engram/engram");
        let user = PathBuf::from("/home/me/go/bin/engram");
        let version = |v: &'static str| move |_: &Path| Some(v.to_string());
        let shipped_one = |user_version: Option<&str>| EmbeddedEngram {
            path: shipped.clone(),
            version: Some("3.7.2".into()),
            shipped: true,
            user_version: user_version.map(str::to_string),
        };
        assert_eq!(
            choose_engram(
                &shipped,
                Some("3.7.2".into()),
                Some(user.clone()),
                version("3.8.0")
            ),
            EmbeddedEngram {
                path: user.clone(),
                version: Some("3.8.0".into()),
                shipped: false,
                user_version: Some("3.8.0".into()),
            }
        );
        // A user version that isn't a release (`dev`) can't be newer.
        for older_or_equal in ["3.7.2", "3.6.0", "dev"] {
            assert_eq!(
                choose_engram(
                    &shipped,
                    Some("3.7.2".into()),
                    Some(user.clone()),
                    version(older_or_equal)
                ),
                shipped_one(Some(older_or_equal)),
                "{older_or_equal}"
            );
        }
        assert_eq!(
            choose_engram(&shipped, Some("3.7.2".into()), Some(user.clone()), |_| None),
            shipped_one(None),
            "no answer"
        );
        assert_eq!(
            choose_engram(&shipped, Some("3.7.2".into()), None, |_| panic!("no user")),
            shipped_one(None)
        );
        assert_eq!(
            choose_engram(
                &shipped,
                Some("3.7.2".into()),
                Some(shipped.clone()),
                |_| { panic!("the shipped one is not probed") }
            ),
            shipped_one(None)
        );
    }

    /// R3-004: whether the Engram that runs is at least as new as the
    /// user's (after an update: the release installed), when both are known.
    #[test]
    fn the_running_engram_is_compared_with_the_users() {
        let runs = |version: Option<&str>, user: Option<&str>| EmbeddedEngram {
            path: PathBuf::from("/app/shell/engram/engram"),
            version: version.map(str::to_string),
            shipped: true,
            user_version: user.map(str::to_string),
        };
        assert_eq!(
            runs(Some("3.7.2"), Some("3.7.2")).at_least_users(),
            Some(true)
        );
        assert_eq!(
            runs(Some("3.7.2"), Some("3.6.0")).at_least_users(),
            Some(true)
        );
        assert_eq!(
            runs(Some("3.7.2"), Some("v3.7.10")).at_least_users(),
            Some(false)
        );
        assert_eq!(runs(None, Some("3.7.2")).at_least_users(), None);
        assert_eq!(runs(Some("3.7.2"), None).at_least_users(), None);
    }

    /// S15: `engram version` runs once per binary while it is unchanged,
    /// and again once it changes (an update replaced it).
    #[test]
    fn the_users_engram_version_is_cached_per_stamp() {
        let dir = scratch("engram-cache");
        let bin = dir.0.join("engram");
        std::fs::write(&bin, "one").unwrap();
        let cache = UserVersions::new(PROBE_WAIT);
        let now = std::time::Instant::now();
        let runs = std::cell::Cell::new(0);
        let probe = |answer: &'static str| {
            let runs = &runs;
            move |_: &Path| {
                runs.set(runs.get() + 1);
                Some(answer.to_string())
            }
        };
        assert_eq!(
            cache.version(&bin, now, probe("3.8.0")).as_deref(),
            Some("3.8.0")
        );
        // A found version is kept as long as the binary is unchanged.
        assert_eq!(
            cache
                .version(&bin, now + 100 * MISS_KEPT, probe("9.9.9"))
                .as_deref(),
            Some("3.8.0")
        );
        assert_eq!(runs.get(), 1);
        std::fs::write(&bin, "a newer build").unwrap();
        assert_eq!(
            cache.version(&bin, now, probe("3.9.0")).as_deref(),
            Some("3.9.0")
        );
        assert_eq!(runs.get(), 2);
        // A binary that can't be stat'ed is not run.
        assert_eq!(
            cache.version(&dir.0.join("gone"), now, probe("1.0.0")),
            None
        );
        assert_eq!(runs.get(), 2);
    }

    /// R3-001: an `engram version` that failed or timed out is kept only
    /// [`MISS_KEPT`], then asked again (the time is injected; a cache of
    /// its own, so other tests can't evict the entry).
    #[test]
    fn a_failed_answer_is_asked_again_later() {
        let dir = scratch("engram-miss");
        let bin = dir.0.join("engram");
        std::fs::write(&bin, "one").unwrap();
        let cache = UserVersions::new(PROBE_WAIT);
        let now = std::time::Instant::now();
        let runs = std::cell::Cell::new(0);
        let probe = |answer: Option<&'static str>| {
            let runs = &runs;
            move |_: &Path| {
                runs.set(runs.get() + 1);
                answer.map(str::to_string)
            }
        };
        assert_eq!(cache.version(&bin, now, probe(None)), None);
        let soon = now + MISS_KEPT - std::time::Duration::from_secs(1);
        assert_eq!(cache.version(&bin, soon, probe(Some("3.9.0"))), None);
        assert_eq!(runs.get(), 1, "a recent miss is not asked again");
        assert_eq!(
            cache
                .version(&bin, now + MISS_KEPT, probe(Some("3.9.0")))
                .as_deref(),
            Some("3.9.0")
        );
        assert_eq!(runs.get(), 2);
    }

    /// CR 437-438: a binary replaced while it was asked its version: that
    /// answer was the old build's, so the new build is asked (within the
    /// wait), and its answer is the one kept.
    #[test]
    fn a_binary_replaced_while_asked_is_asked_again() {
        let dir = scratch("engram-replaced");
        let bin = dir.0.join("engram");
        std::fs::write(&bin, "one").unwrap();
        let cache = UserVersions::new(PROBE_WAIT);
        let now = std::time::Instant::now();
        let runs = std::cell::Cell::new(0);
        let version = cache.version(&bin, now, |path| {
            runs.set(runs.get() + 1);
            if runs.get() == 1 {
                std::fs::write(path, "an older replacement build").unwrap();
                Some("3.9.0".to_string())
            } else {
                Some("3.0.0".to_string())
            }
        });
        assert_eq!(version.as_deref(), Some("3.0.0"));
        assert_eq!(runs.get(), 2);
        assert_eq!(
            cache
                .version(&bin, now, |_| panic!("kept for this build"))
                .as_deref(),
            Some("3.0.0")
        );
        // Replaced on every run: past the wait, the version is unknown.
        let cache = UserVersions::new(std::time::Duration::ZERO);
        let other = dir.0.join("churning");
        std::fs::write(&other, "0").unwrap();
        let version = cache.version(&other, now, |path| {
            let len = std::fs::metadata(path).unwrap().len();
            std::fs::write(path, "x".repeat(len as usize + 1)).unwrap();
            Some("9.9.9".to_string())
        });
        assert_eq!(version, None);
    }

    /// R3-002: tab starts resolving the same binary at once share one
    /// `engram version`, its answer or its miss.
    #[test]
    fn concurrent_starts_share_one_probe() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = scratch("engram-single-flight");
        let cache = UserVersions::new(std::time::Duration::from_secs(10));
        let now = std::time::Instant::now();
        for (name, answer) in [("engram", Some("3.9.0")), ("silent", None)] {
            let bin = dir.0.join(name);
            std::fs::write(&bin, name).unwrap();
            let runs = AtomicUsize::new(0);
            let answers: Vec<Option<String>> = std::thread::scope(|scope| {
                let starts: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            cache.version(&bin, now, |_| {
                                runs.fetch_add(1, Ordering::SeqCst);
                                std::thread::sleep(std::time::Duration::from_millis(300));
                                answer.map(str::to_string)
                            })
                        })
                    })
                    .collect();
                starts
                    .into_iter()
                    .map(|start| start.join().unwrap())
                    .collect()
            });
            assert_eq!(runs.load(Ordering::SeqCst), 1, "{name}");
            assert!(
                answers.iter().all(|got| got.as_deref() == answer),
                "{name}: {answers:?}"
            );
        }
    }

    /// R3-002: a start waiting for another's probe waits at most the
    /// cache's bound, then counts the version as unknown (without running
    /// it again); a probe that panicked doesn't leave others waiting.
    #[test]
    fn waiting_for_another_probe_is_bounded() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = scratch("engram-wait");
        let bin = dir.0.join("engram");
        std::fs::write(&bin, "one").unwrap();
        let cache = UserVersions::new(std::time::Duration::from_millis(100));
        let now = std::time::Instant::now();
        let runs = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let slow = scope.spawn(|| {
                cache.version(&bin, now, |_| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    Some("3.9.0".to_string())
                })
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            let started = std::time::Instant::now();
            let waited = cache.version(&bin, now, |_| {
                runs.fetch_add(1, Ordering::SeqCst);
                Some("9.9.9".to_string())
            });
            assert_eq!(waited, None);
            assert!(started.elapsed() < std::time::Duration::from_millis(1000));
            assert_eq!(slow.join().unwrap().as_deref(), Some("3.9.0"));
        });
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // Panicking mid-probe releases the binary for the next start.
        let other = dir.0.join("panics");
        std::fs::write(&other, "one").unwrap();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache.version(&other, now, |_| panic!("probe failed"))
        }));
        assert!(panicked.is_err());
        assert_eq!(
            cache
                .version(&other, now, |_| Some("3.9.0".to_string()))
                .as_deref(),
            Some("3.9.0")
        );
    }

    /// R1-001: relative and empty PATH entries are never searched (they
    /// would resolve against some current folder).
    #[test]
    fn only_absolute_path_entries_are_searched() {
        let rel = format!("pi-rpc-embedded-rel-{}", std::process::id());
        let base = std::env::temp_dir().join(&rel);
        let _cleanup = Scratch(base.clone());
        let name = if cfg!(windows) {
            "engram.exe"
        } else {
            "engram"
        };
        touch(&base.join(name));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(base.join(name), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let path = |dirs: &[&OsStr]| std::env::join_paths(dirs).unwrap();
        assert_eq!(engram_on(&path(&[OsStr::new(&rel)])), None, "relative");
        assert_eq!(engram_on(&path(&[OsStr::new("")])), None, "empty");
        assert_eq!(
            engram_on(&path(&[OsStr::new(""), OsStr::new(&rel), base.as_os_str()])),
            Some(base.join(name))
        );
    }

    /// A real `engram version`: its answer, or nothing past the timeout.
    #[cfg(unix)]
    #[test]
    fn the_users_engram_is_asked_its_version() {
        let dir = scratch("engram-probe");
        let script = |name: &str, body: &str| script(&dir.0, name, body);
        let good = script(
            "engram",
            "[ \"$1\" = version ] && echo 'engram v3.9.1' && echo 'Update available'",
        );
        let slow = script("slow", "exec sleep 5");
        let short = std::time::Duration::from_secs(1);
        assert_eq!(probe_engram_version(&good, short).as_deref(), Some("3.9.1"));
        let started = std::time::Instant::now();
        assert_eq!(probe_engram_version(&slow, short), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
    }

    /// CR 491: an `engram version` that exits with an error is no answer,
    /// whatever it printed.
    #[cfg(unix)]
    #[test]
    fn a_failed_engram_version_is_no_answer() {
        let dir = scratch("engram-probe-failed");
        let failed = script(&dir.0, "engram", "echo 'engram 3.9.0'; exit 1");
        let short = std::time::Duration::from_secs(2);
        assert_eq!(probe_engram_version(&failed, short), None);
    }

    /// CR 819: a launcher that can't be removed (not merely gone) stops the
    /// removal before anything else goes: the payload stays whole, with its
    /// marker, and the next start removes it.
    #[cfg(unix)]
    #[test]
    fn a_launcher_that_cannot_go_stops_the_removal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("launcher-stays");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        let old = dir.0.join("shell-1.0.0");
        let node = payload(&old, false);
        let bin = cli_of(&old).parent().unwrap().to_path_buf();
        touch(&bin.join("probe"));
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::remove_file(bin.join("probe")).is_ok() {
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
            eprintln!("skipped: running as root, a read-only folder's files can go");
            return;
        }
        let removed = remove_stale_payloads_at(&exe, "2.0.0", false, false);
        let node_left = node.is_file();
        let marker = std::fs::read_to_string(old.join("payload.json"));
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(removed.is_empty(), "{removed:?}");
        assert!(node_left, "nothing else went");
        assert_eq!(marker.unwrap(), MARKER_TEXT);
        assert_eq!(remove_stale_payloads_at(&exe, "2.0.0", false, false), [old]);
    }

    /// An executable shell script `dir/name` running `body`.
    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;

        let path = dir.join(name);
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// An embedded install at `dir` shipping Engram 3.7.2.
    #[cfg(unix)]
    fn shipping_engram(dir: &Path) -> (EmbeddedInstall, PathBuf) {
        let root = dir.join("shell");
        payload(&root, false);
        std::fs::write(root.join("payload.json"), r#"{"engram":"3.7.2"}"#).unwrap();
        let shipped = root.join("engram").join("engram");
        touch(&shipped);
        let found = install_at(&dir.join("gentle-shell-gpui"), home, false, false).unwrap();
        (found, shipped)
    }

    /// R3-002: the first tab start already runs the user's newer Engram
    /// (an older binary never opens a newer data folder): it asks it
    /// there. One that doesn't answer within [`PROBE_TIMEOUT`] counts as
    /// unknown (the shipped one runs), and isn't waited for again until
    /// [`MISS_KEPT`] passed.
    #[cfg(unix)]
    #[test]
    fn the_first_tab_start_runs_the_users_newer_engram() {
        let dir = scratch("engram-launch");
        let (found, shipped) = shipping_engram(&dir.0);
        let newer = dir.0.join("newer");
        let user = script(&newer, "engram", "echo 'engram 3.9.0'");
        let runs = |path: &Path| env_of(&found.env(path.as_os_str()), "ENGRAM_BIN");
        assert_eq!(runs(&newer), Some(user.clone()), "first start");
        script(&newer, "engram", "echo 'engram 3.6.0 (older)'");
        assert_eq!(
            runs(&newer),
            Some(shipped.clone()),
            "replaced by an older one"
        );
        let slow = dir.0.join("slow");
        script(&slow, "engram", "exec sleep 10");
        let started = std::time::Instant::now();
        assert_eq!(runs(&slow), Some(shipped.clone()), "no answer");
        assert!(started.elapsed() < PROBE_TIMEOUT + std::time::Duration::from_secs(2));
        let started = std::time::Instant::now();
        assert_eq!(runs(&slow), Some(shipped));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "kept"
        );
    }

    /// R3-003: Setup's answer ([`EmbeddedInstall::resolve_engram_on`]) and
    /// a tab start on the same PATH pick the same binary.
    #[cfg(unix)]
    #[test]
    fn setup_and_a_tab_start_pick_the_same_engram() {
        let dir = scratch("engram-same");
        let (found, shipped) = shipping_engram(&dir.0);
        let newer = dir.0.join("newer");
        let older = dir.0.join("older");
        let user = script(&newer, "engram", "echo 'engram 3.9.0'");
        script(&older, "engram", "echo 'engram 3.0.0'");
        for (dirs, expected) in [
            (vec![newer.clone(), older.clone()], user.clone()),
            (vec![older.clone(), newer.clone()], shipped.clone()),
            (vec![dir.0.join("none")], shipped.clone()),
        ] {
            let path = std::env::join_paths(&dirs).unwrap();
            let setup = found.resolve_engram_on(&path).unwrap();
            assert_eq!(setup.path, expected, "{dirs:?}");
            assert_eq!(
                env_of(&found.env(&path), "ENGRAM_BIN"),
                Some(setup.path),
                "{dirs:?}"
            );
        }
    }

    /// S21: the launcher a one-shot caller gets (music's mood) never runs
    /// `engram version`: a user Engram not asked yet counts as unknown (the
    /// shipped one), one a tab start already asked keeps its answer.
    #[cfg(unix)]
    #[test]
    fn the_launcher_never_asks_engram_its_version() {
        let dir = scratch("engram-launcher");
        let (found, shipped) = shipping_engram(&dir.0);
        let newer = dir.0.join("newer");
        let asked = dir.0.join("asked");
        let user = script(
            &newer,
            "engram",
            &format!("touch '{}'; echo 'engram 3.9.0'", asked.display()),
        );
        let launcher = found.launcher(newer.as_os_str());
        assert!(!asked.exists(), "the launcher ran engram version");
        assert_eq!(launcher.node, found.node());
        assert_eq!(launcher.cli, found.cli());
        assert_eq!(env_of(&launcher.env, "ENGRAM_BIN"), Some(shipped.clone()));
        assert_eq!(
            env_of(&launcher.env, "GENTLE_SHELL_HOME"),
            Some(home().unwrap().join("agent"))
        );
        // A tab start asks; the launcher then names the newer one it found.
        assert_eq!(
            env_of(&found.env(newer.as_os_str()), "ENGRAM_BIN"),
            Some(user.clone())
        );
        assert!(asked.exists());
        std::fs::remove_file(&asked).unwrap();
        let launcher = found.launcher(newer.as_os_str());
        assert_eq!(env_of(&launcher.env, "ENGRAM_BIN"), Some(user));
        assert!(!asked.exists());
    }

    /// S15, S3a: the chosen Engram (here the user's) is the one both
    /// variables name; memory stays shared (no data folder or port).
    #[test]
    fn the_chosen_engram_is_the_one_it_runs() {
        let dir = scratch("engram-chosen");
        let exe = dir.0.join("gentle-shell-gpui");
        let root = dir.0.join("shell");
        payload(&root, false);
        touch(&root.join("engram").join("engram"));
        let found = install_at(&exe, home, false, false).unwrap();
        let user = PathBuf::from("/home/me/go/bin/engram");
        let env = found.env_with(OsStr::new(""), Some(&user));
        assert_eq!(env_of(&env, "GENTLE_AI_ENGRAM_BIN"), Some(user.clone()));
        assert_eq!(env_of(&env, "ENGRAM_BIN"), Some(user));
        for key in [
            "ENGRAM_DATA_DIR",
            "ENGRAM_URL",
            "ENGRAM_PORT",
            "ENGRAM_SERVER_MODE",
        ] {
            assert_eq!(env_of(&env, key), None, "{key}");
        }
        let env = found.env_with(OsStr::new(""), None);
        assert_eq!(env_of(&env, "ENGRAM_BIN"), None);
    }
}
