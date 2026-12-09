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
//! inherit that environment.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The app's data folder override (`crates/app/src/shared/data_dir.rs`).
/// `gentle-shell-server` inherits it from the isolated app that starts it,
/// so both reach the same home.
const DATA_DIR_OVERRIDE: &str = "GENTLE_SHELL_GPUI_DATA_DIR";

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

    /// The global npm prefix earlier versions gave it, in its home: tools a
    /// session installed there with `npm install -g` stay on its PATH.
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
    /// the user's projects stay the user's (S22). Pi's own package installs
    /// pass `--prefix` themselves.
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

/// The version in `engram version`'s output: its first line's last word,
/// without a `v`, when it is a version.
fn engram_version_word(text: &str) -> Option<String> {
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
    /// A binary that can't be stat'ed is not run.
    fn version(
        &self,
        path: &Path,
        now: std::time::Instant,
        probe: impl FnOnce(&Path) -> Option<String>,
    ) -> Option<String> {
        // Stat before running, so a change mid-run only costs another run later.
        let stamp = crate::file_cache::Stamp::of(path)?;
        let deadline = std::time::Instant::now() + self.wait;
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
    probe: impl FnOnce(&Path) -> Option<String>,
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
    let (_, stdout) = crate::launch::output_within(&mut command, timeout)?;
    engram_version_word(&stdout)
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
/// links, files, or other folders. Returns what it removed.
fn remove_stale_payloads_at(exe: &Path, version: &str, windows: bool, macos: bool) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let in_use = payload_root(exe, version, windows, macos).map(|(root, _)| root);
    let own = dir.join(versioned(version));
    let own_in_use = in_use.as_deref() == Some(own.as_path());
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
        .filter(|path| Some(path) != in_use.as_ref() && remove_payload(path))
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

/// A folder with a payload's Node or gentle-pi, even a partly removed one.
fn looks_like_payload(path: &Path) -> bool {
    is_real_dir(&path.join("node")) || is_real_dir(&path.join("node_modules").join("gentle-pi"))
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

/// Removes `path`, its [`MARKER`] first so a removal cut short leaves a
/// payload nothing launches. Logs a failure instead of returning it.
fn remove_payload(path: &Path) -> bool {
    let _ = std::fs::remove_file(path.join(MARKER));
    match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "could not remove the old Gentle Shell payload {}: {error}",
                path.display()
            );
            false
        }
    }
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
        touch(&root.join("payload.json"));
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

    /// D4: a folder that doesn't look like a payload (no `node/` nor
    /// `node_modules/gentle-pi`) stays, whatever its name.
    #[test]
    fn folders_that_are_not_payloads_are_kept() {
        let dir = scratch("not-payload");
        let exe = dir.0.join("gentle-shell-gpui");
        payload(&dir.0.join("shell-2.0.0"), false);
        touch(&dir.0.join("shell-1.0.0").join("notes.txt"));
        touch(&dir.0.join("shell").join("notes.txt"));
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(names_in(&dir.0), ["shell", "shell-1.0.0", "shell-2.0.0"]);
        // Half a payload (only its Node, or only gentle-pi) still is one.
        touch(&dir.0.join("shell-1.0.0").join("node").join("x"));
        touch(
            &dir.0
                .join("shell")
                .join("node_modules")
                .join("gentle-pi")
                .join("x"),
        );
        remove_stale_payloads_at(&exe, "2.0.0", false, false);
        assert_eq!(names_in(&dir.0), ["shell-2.0.0"]);
    }

    /// D4: a staging folder an update is filling right now is fresh and
    /// stays; one older than an hour was left by a crash and goes.
    #[test]
    fn only_stale_staging_folders_are_removed() {
        let dir = scratch("staging");
        let exe = dir.0.join("gentle-shell-gpui");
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
        assert_eq!(names_in(&dir.0), [".shell-staging-1", ".shell-staging-3"]);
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
            ("GENTLE_TOWER_HOME", home.join("tower").join("sessions")),
        ] {
            assert_eq!(env_of(&env, key), Some(path), "{key}");
        }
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
            engram_version_word("engram 3.7.2\n").as_deref(),
            Some("3.7.2")
        );
        assert_eq!(
            engram_version_word("engram v3.8.0\nUpdate available: 3.8.0 -> 3.9.0").as_deref(),
            Some("3.8.0")
        );
        assert_eq!(engram_version_word("engram dev"), None);
        assert_eq!(engram_version_word(""), None);
    }

    /// S12, S15: the shipped Engram's version is read from `payload.json`,
    /// never by running it.
    #[test]
    fn the_shipped_version_comes_from_the_payload() {
        let dir = scratch("shipped-version");
        let root = dir.0.join("shell");
        payload(&root, false);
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
