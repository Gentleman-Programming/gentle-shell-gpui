//! Where agents run (`gentle_core::backend`): the choice saved in the app's
//! `settings.json`, the WSL distro a project folder implies, that
//! environment's login PATH and Gentle Shell homes, the WSL distros on this
//! computer, and what runs through it: `gentle-shell` (agent tabs and its
//! commands), terminals and `git`.

pub mod engram;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use gentle_core::backend::{self, Backend, Distro};
use gpui_kit::App;
use serde_json::Value;

/// How long the backend may take to answer a probe: a stopped WSL distro
/// or VM boots first.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// The saved choice, read once: `git` asks for it on every refresh.
static SAVED: RwLock<Option<Backend>> = RwLock::new(None);

/// Read the backend's homes, if agents run in one, in the background. That
/// finds its `gentle-shell` and, unless gentle-ai manages it, asks its
/// `--version` through [`launch_spec`], which also keeps what the first tab
/// there needs (its login PATH, its `gentle-shell`); a tab starting meanwhile
/// waits for those probes in flight ([`Probed`]) instead of asking again.
///
/// Lock order, never the reverse: [`SYNCING`] → an [`engram`] plan's probe
/// → a [`SHELLS`] key's probe → a [`PATHS`] key's probe (`own_shell` reads
/// `login_path` inside its probe, so a forget meanwhile leaves its answer
/// unkept). [`SYNCED`], [`HOMES_OF`], each
/// cache's kept answers and its map of per-key probe locks are only held
/// briefly, with nothing taken inside them but `pi_rpc`'s homes inside
/// [`HOMES_OF`].
pub fn init(cx: &mut App) {
    cx.background_executor()
        .spawn(async {
            sync_homes();
        })
        .detach();
}

/// The backend new agent tabs use; [`Backend::Local`] when none is saved.
pub fn saved() -> Backend {
    if let Some(known) = SAVED.read().ok().and_then(|saved| saved.clone()) {
        return known;
    }
    let choice = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, backend::KEY))
        .map_or_else(Backend::default, |value| Backend::from_json(&value));
    if let Ok(mut saved) = SAVED.write() {
        *saved = Some(choice.clone());
    }
    choice
}

/// Save the backend new agent tabs use (`null` for this computer).
pub fn save(choice: &Backend) -> std::io::Result<()> {
    let path = crate::shared::themes::store_path()
        .ok_or_else(|| std::io::Error::other("no data folder"))?;
    crate::shared::themes::write_key(&path, backend::KEY, choice.to_json().unwrap_or(Value::Null))?;
    if let Ok(mut saved) = SAVED.write() {
        *saved = Some(choice.clone());
    }
    Ok(())
}

/// Where work rooted at `cwd` runs: the distro of a folder under
/// `\\wsl.localhost\<distro>\`, else the saved choice.
pub fn for_tab(cwd: &Path) -> Backend {
    Backend::for_folder(&cwd.to_string_lossy()).unwrap_or_else(saved)
}

/// How `choice` reads `path`, a path on this computer, or why it can't.
fn reach(choice: &Backend, path: &Path) -> Result<String> {
    choice.path(&path.to_string_lossy()).ok_or_else(|| {
        anyhow!(
            "{} can't reach {}. Open the project from a folder it can reach.",
            choice.label(),
            path.display()
        )
    })
}

/// The launch of an agent tab's `gentle-shell --mode rpc` in `cwd` on
/// `choice`, with `env` set and each `files` variable naming a host file as
/// the backend reads it. Blocking: a backend's first launch asks for its
/// login PATH.
pub fn launch_spec(
    choice: &Backend,
    cwd: &Path,
    env: &[(String, String)],
    files: &[(String, &Path)],
) -> Result<pi_rpc::LaunchSpec> {
    let folder = reach(choice, cwd)?;
    let Some(mut launch) = choice.launch(&folder) else {
        let mut spec = pi_rpc::resolve_backend(cwd)?;
        spec.env
            .extend(env.iter().map(|(k, v)| (k.clone(), v.into())));
        spec.env.extend(
            files
                .iter()
                .map(|(k, p)| (k.clone(), p.as_os_str().to_owned())),
        );
        // Their commands (`gentle-browser`, …) find this app by its record,
        // not by the data folder an agent home implies (its own `%APPDATA%`
        // on Windows). WSL forwards it to Windows programs below;
        // other backends cannot reach the app's loopback port.
        if let Some(record) = crate::platform::instance::record_path() {
            spec.env.push((
                crate::platform::instance::AGENT_ENV.into(),
                record.into_os_string(),
            ));
        }
        return Ok(spec);
    };
    // Files the agent shares with the app while it runs (its canvas) are read
    // in place; the backend must see them.
    let mut all = env.to_vec();
    for (key, file) in files {
        all.push((key.clone(), reach(choice, file)?));
    }
    let Shell {
        path: found,
        managed,
    } = shell(choice);
    // Its own folders are in the PATH both routes below set.
    let path = login_path(choice).map(|login| match &managed {
        Some(managed) => managed.path_there(&login),
        None => login,
    });
    // WSL appends Windows' PATH: an agent there must not start Windows'
    // install through interop (its packages load over 9P, minutes slower).
    if let Some(found) = found
        && backend::is_windows_file(&found)
    {
        return Err(anyhow!(
            "Only Windows' gentle-shell is visible from {} ({found}). Install it there: \
             Setup & requirements has the command.",
            choice.label()
        ));
    }
    let mut path = path.as_deref();
    // Only wsl.exe passes variables on without showing them on its command
    // line; a proxy's may hold a password.
    let mut carried = Vec::new();
    if matches!(choice, Backend::Wsl { .. }) {
        let (env, argv) = backend::wsl_login_vars(
            &login(choice).map(|login| login.vars).unwrap_or_default(),
            |name| std::env::var(name).ok(),
        );
        launch.extend(argv);
        carried = env;
    }
    if matches!(choice, Backend::Wsl { .. })
        && let Some(bin) = crate::platform::shims::shim_dir()
        && let Ok(exe) = std::env::current_exe()
        && let Some(record) = crate::platform::instance::record_path()
    {
        crate::platform::shims::wsl_commands(&mut launch, &bin.join("wsl"), &exe, &record, path);
        // The WSL prefix sets PATH before env starts the agent.
        path = None;
    }
    let mut spec = pi_rpc::remote_backend(&launch, managed.as_ref(), path, &all, |file| {
        stage(choice, file)
    })?;
    spec.env
        .extend(carried.into_iter().map(|(k, v)| (k, v.into())));
    Ok(spec)
}

/// A backend's own `gentle-shell`.
#[derive(Clone)]
struct Shell {
    /// Where it is on the login PATH.
    path: Option<String>,
    /// gentle-ai's managed install, when it is that one's.
    managed: Option<pi_rpc::ManagedInstall>,
}

/// The `gentle-shell` of each backend, for tab starts.
static SHELLS: LazyLock<Probed<Backend, Shell>> = LazyLock::new(Probed::new);

/// The `gentle-shell` of `choice`, asked once per backend for tab starts and
/// Settings ([`forget_paths`] asks again) ([`own_shell_in`]).
fn shell(choice: &Backend) -> Shell {
    own_shell_in(
        &SHELLS,
        choice,
        || login_path(choice),
        |path| shell_with(choice, path),
    )
}

/// Where `gentle-shell` is in `choice` ([`shell`]).
pub fn own_shell(choice: &Backend) -> Option<String> {
    shell(choice).path
}

/// gentle-ai's managed install, when it is the `gentle-shell` of `choice`
/// ([`shell`]).
pub fn managed_install(choice: &Backend) -> Option<pi_rpc::ManagedInstall> {
    shell(choice).managed
}

/// [`shell`] through `cache`, with `path` asking `choice`'s login PATH and
/// `lookup` finding `gentle-shell` (and whose install it is) with a PATH
/// (`None`: the backend's default one). Only the login PATH's answer is
/// kept: with that PATH unknown (a distro still booting, a probe that timed
/// out) the default PATH's answer, which may differ, serves this call alone.
/// The PATH is asked inside `cache`'s probe, so a forget after it was read
/// (an installation recheck, [`forget_paths`]) leaves that answer unkept.
fn own_shell_in<T: Clone>(
    cache: &Probed<Backend, T>,
    choice: &Backend,
    path: impl FnOnce() -> Option<String>,
    lookup: impl Fn(Option<&str>) -> T,
) -> T {
    cache
        .get_or_probe_or(choice, || path().map(|path| lookup(Some(&path))).ok_or(()))
        .unwrap_or_else(|()| lookup(None))
}

/// The `gentle-shell` `choice` has on the PATH `path` (`None`: its default
/// one), every probe of it with that same PATH and within [`PROBE_TIMEOUT`].
fn shell_with(choice: &Backend, path: Option<&str>) -> Shell {
    let found = shell_path_with(choice, path);
    // A Windows install seen through interop isn't the backend's.
    let managed = found
        .as_deref()
        .filter(|found| !backend::is_windows_file(found))
        .and_then(|found| {
            pi_rpc::ManagedInstall::in_backend(found, |script, args| {
                let args = [&["-c", script, "sh"], args].concat();
                run_with(choice, path, "sh", &args)
                    .filter(|(ok, _)| *ok)
                    .map(|(_, out)| out)
            })
        });
    Shell {
        path: found,
        managed,
    }
}

/// A file the app gives every agent (its instructions, its extensions),
/// copied into `choice`, which may not see this computer's files (a
/// container): its path there, `~/.cache/gentle-shell-gpui/<hash>-<name>`.
/// Named by content, so app versions side by side never mix; copied once.
fn stage(choice: &Backend, file: &Path) -> Option<String> {
    static STAGED: LazyLock<Mutex<HashSet<(Backend, String)>>> = LazyLock::new(Mutex::default);
    let bytes = std::fs::read(file).ok()?;
    let hash = {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        hasher.finish()
    };
    let home = remote_home(choice)?;
    let name = file.file_name()?.to_string_lossy();
    let there = format!("{home}/.cache/gentle-shell-gpui/{hash:016x}-{name}");
    let key = (choice.clone(), there.clone());
    if STAGED.lock().ok()?.contains(&key) {
        return Some(there);
    }
    put_file(choice, file, &there, false).ok()?;
    STAGED.lock().ok()?.insert(key);
    Some(there)
}

/// How long a copy into the backend may take (Engram, uv, Tower's source:
/// tens of MB); a backend that hangs fails the step instead of holding it.
const COPY_TIMEOUT: Duration = Duration::from_secs(300);

/// Copy `file` from this computer to `there` (absolute) in `choice`,
/// executable when `executable`. Written beside and moved in, so whatever
/// reads it meanwhile never sees half. Blocking, within [`COPY_TIMEOUT`].
pub fn put_file(
    choice: &Backend,
    file: &Path,
    there: &str,
    executable: bool,
) -> Result<(), String> {
    let mode = if executable { "chmod 755" } else { "true" };
    let script =
        format!(r#"mkdir -p "${{1%/*}}" && cat > "$1.$$" && {mode} "$1.$$" && mv -f "$1.$$" "$1""#);
    let mut command = in_root(choice, &["sh", "-c", &script, "sh", there])
        .ok_or("Agents run on this computer.")?;
    command
        .stdin(std::fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?)
        .stderr(std::process::Stdio::null());
    match pi_rpc::output_within(&mut command, COPY_TIMEOUT) {
        Some((true, _)) => Ok(()),
        Some((false, _)) => Err(format!("Couldn't write {there} on {}.", choice.label())),
        None => Err(format!(
            "{} didn't answer while copying {there}.",
            choice.label()
        )),
    }
}

/// Copy the folder `dir` from this computer to `there` (absolute) in
/// `choice`, replacing what was there in one step, as a tar stream: only
/// `tar` is needed there. Unix file modes travel; Windows has none, so the
/// caller marks what must run. Blocking.
pub fn put_dir(choice: &Backend, dir: &Path, there: &str) -> Result<(), String> {
    let script = r#"rm -rf "$1.part" && mkdir -p "$1.part" && tar -xf - --no-same-owner -C "$1.part" && rm -rf "$1" && mv "$1.part" "$1""#;
    let mut command = in_root(choice, &["sh", "-c", script, "sh", there])
        .ok_or("Agents run on this computer.")?;
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't reach {}: {e}", choice.label()))?;
    let stdin = child.stdin.take().ok_or("no input")?;
    let dir = dir.to_path_buf();
    let writer = std::thread::spawn(move || -> std::io::Result<()> {
        let mut tar = tar::Builder::new(stdin);
        tar.follow_symlinks(false);
        tar.append_dir_all(".", &dir)?;
        tar.into_inner().map(drop)
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Couldn't reach {}: {e}", choice.label()))?;
    let written = writer.join().map_err(|_| "The copy stopped.".to_string())?;
    match (out.status.success(), written) {
        (true, Ok(())) => Ok(()),
        (_, Err(e)) => Err(format!("Couldn't copy into {}: {e}", choice.label())),
        (false, _) => Err(format!(
            "Couldn't unpack into {there} on {}: {}",
            choice.label(),
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// `argv` in `choice` from its root folder with its login PATH, for the
/// caller to run (and log); `None` on this computer.
pub fn in_root(choice: &Backend, argv: &[&str]) -> Option<Command> {
    let mut launch = choice.launch("/")?;
    launch.push("env".to_string());
    launch.extend(login_path(choice).map(|path| format!("PATH={path}")));
    launch.extend(argv.iter().map(|arg| arg.to_string()));
    let (program, args) = launch.split_first()?;
    let mut command = pi_rpc::command(program);
    // This computer's PATH finds the launcher (wsl.exe, orb, docker); the
    // backend's travels as an argument.
    command.args(args).env("PATH", pi_rpc::child_path());
    Some(command)
}

/// `argv` in the folder `cwd` where its agents run, with that backend's
/// login PATH; `None` when they run on this computer.
pub fn in_folder(cwd: &Path, argv: &[&str]) -> Option<Command> {
    let choice = for_tab(cwd);
    let mut launch = choice.launch(&reach(&choice, cwd).ok()?)?;
    launch.push("env".to_string());
    launch.extend(login_path(&choice).map(|path| format!("PATH={path}")));
    launch.extend(argv.iter().map(|arg| arg.to_string()));
    let (program, args) = launch.split_first()?;
    let mut command = pi_rpc::command(program);
    command.args(args);
    Some(command)
}

/// Where the app keeps what it installs in `choice` (Java, Maestro):
/// `~/.local/share/gentle-shell-gpui` there.
pub fn toolchain(choice: &Backend) -> Option<String> {
    Some(format!(
        "{}/.local/share/gentle-shell-gpui",
        remote_home(choice)?
    ))
}

/// `choice`'s machine as `std::env::consts::ARCH` names it (`x86_64`,
/// `aarch64`), for downloads built for it.
pub fn arch(choice: &Backend) -> Option<&'static str> {
    let (_, out) = run_in(choice, &["uname".to_string(), "-m".to_string()])?;
    match out.trim() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

/// The backend user's home folder, as the backend reads it, asked once per
/// backend. Blocking.
pub fn remote_home(choice: &Backend) -> Option<String> {
    static HOMES: LazyLock<Mutex<HashMap<Backend, String>>> = LazyLock::new(Mutex::default);
    if let Some(home) = HOMES.lock().ok()?.get(choice) {
        return Some(home.clone());
    }
    let (ok, home) = run_in(
        choice,
        &["sh", "-c", r#"printf %s "$HOME""#].map(str::to_string),
    )?;
    let home = home.trim().trim_end_matches('/').to_string();
    if !ok || !home.starts_with('/') {
        return None;
    }
    HOMES.lock().ok()?.insert(choice.clone(), home.clone());
    Some(home)
}

/// `gentle-shell` where `cwd`'s agents run, for its own commands in that
/// folder (`install -l`, `upgrade`): [`pi_rpc::LaunchSpec::launcher_command`]
/// runs them. Blocking, like [`launch_spec`].
pub fn shell_spec(cwd: &Path) -> Result<pi_rpc::LaunchSpec> {
    launch_spec(&for_tab(cwd), cwd, &[], &[])
}

/// `gentle-shell` where new agent tabs run, for commands about the
/// installation (`--version`, `setup`, `install`): from the user's home
/// here, or the backend's root, which every backend has (a container may not
/// see this computer's home). Blocking, like [`launch_spec`].
pub fn home_shell_spec() -> Result<pi_rpc::LaunchSpec> {
    match saved() {
        Backend::Local => {
            pi_rpc::resolve_backend(&dirs::home_dir().unwrap_or_else(std::env::temp_dir))
        }
        choice => launch_spec(&choice, Path::new("/"), &[], &[]),
    }
}

/// A folder work runs in: one on this computer, run where its agents run
/// ([`for_tab`]), or one on another machine (a path there, as its server
/// reads it), run there by that machine's server for a tab following one
/// of its sessions. Its path reads as the folder's ([`Path`]); a path on
/// another machine is never one on this computer, so nothing here reads it
/// from this computer's disk.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Folder {
    path: PathBuf,
    machine: Option<crate::features::remote::Runner>,
}

impl Folder {
    /// `path`, on this computer.
    pub fn here(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            machine: None,
        }
    }

    /// `path` on the machine `machine` runs programs on.
    pub fn on(machine: crate::features::remote::Runner, path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            machine: Some(machine),
        }
    }

    /// Another path on the same machine.
    pub fn at(&self, path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            machine: self.machine.clone(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `relative` inside it, as its machine reads paths: on another
    /// machine with `/` whatever this computer joins its own with
    /// ([`gentle_core::remote_path`]); here as [`Path::join`] does. It
    /// stands for the `Path` one the folder derefs to, so another machine's
    /// folder is never joined with `\` on Windows.
    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        if !self.is_remote() {
            return self.path.join(relative);
        }
        PathBuf::from(gentle_core::remote_path::join(
            &self.path.to_string_lossy(),
            &relative.as_ref().to_string_lossy(),
        ))
    }

    /// The other machine it is on; `None` on this computer.
    pub fn machine(&self) -> Option<&crate::features::remote::Runner> {
        self.machine.as_ref()
    }

    /// Whether it is on another machine.
    pub fn is_remote(&self) -> bool {
        self.machine.is_some()
    }
}

impl std::ops::Deref for Folder {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

/// What every git the app runs gets first: no file-system monitor. With
/// `core.fsmonitor` on (Git for Windows offers it at install), one `git
/// status` starts a `git fsmonitor--daemon` that outlives the command and
/// the app, watching the whole folder; the app's polls left one behind in
/// every repository and worktree it showed, each working through every file
/// a build or test writes. The person's own git keeps theirs.
pub const NO_DAEMON: [&str; 2] = ["-c", "core.fsmonitor=false"];

/// `git` for the repository at `cwd`, run where `cwd`'s agents run (in a
/// WSL distro instead of over `\\wsl.localhost`, which is slow), with `env`
/// set and [`NO_DAEMON`]; the caller adds the arguments. A folder the
/// backend can't reach runs on this computer, the only place that can read
/// it.
pub fn git(cwd: &Path, env: &[(&str, &str)]) -> Command {
    git_command(cwd, env, None)
}

/// [`git`] for a run stopped at `deadline` (the git module's bounded
/// reads). Run through a backend, the deadline also holds inside it: killing
/// `wsl.exe` or the command on this computer doesn't end the `git` it
/// started in the distro, so there `timeout` kills git too.
pub fn git_within(cwd: &Path, env: &[(&str, &str)], deadline: Duration) -> Command {
    git_command(cwd, env, Some(deadline))
}

fn git_command(cwd: &Path, env: &[(&str, &str)], deadline: Option<Duration>) -> Command {
    // The tests build their repositories inside the temp directory; a machine
    // whose temp directory lives inside a repository (a versioned home) must
    // not let discovery walk out of it and adopt that outer repository.
    #[cfg(test)]
    let ceiling = std::env::temp_dir().to_string_lossy().into_owned();
    #[cfg(test)]
    let mut env = env.to_vec();
    #[cfg(test)]
    env.push(("GIT_CEILING_DIRECTORIES", ceiling.as_str()));
    #[cfg(test)]
    let env = env.as_slice();
    let choice = for_tab(cwd);
    let launch = reach(&choice, cwd)
        .ok()
        .and_then(|folder| choice.launch(&folder));
    let mut command = match launch.as_deref() {
        Some([program, args @ ..]) => {
            let mut command = pi_rpc::command(program);
            command.args(args);
            if let Some(deadline) = deadline {
                command.args(backend::killed_after(deadline));
            }
            command
                .arg("env")
                .args(env.iter().map(|(key, value)| format!("{key}={value}")))
                .arg("git");
            command
        }
        _ => {
            let mut command = pi_rpc::command("git");
            command.current_dir(cwd).envs(env.iter().copied());
            command
        }
    };
    command.args(NO_DAEMON);
    command
}

/// A path `git` printed for the repository at `cwd` (its top level, a
/// worktree), as this computer reads it: in the same form as `cwd`, which
/// Windows canonicalizes to `\\?\UNC\wsl.localhost\…`, so prefixes compare.
pub fn host_path(cwd: &Path, printed: &str) -> PathBuf {
    let host = for_tab(cwd).host_path(printed);
    match host.strip_prefix(r"\\") {
        Some(share) if cwd.to_string_lossy().starts_with(r"\\?\UNC\") => {
            PathBuf::from(format!(r"\\?\UNC\{share}"))
        }
        _ => PathBuf::from(host),
    }
}

/// `host`, a path on this computer, as the backend that runs work rooted at
/// `cwd` reads it (for `git worktree add <folder>`); as it is when the
/// backend can't reach it.
pub fn there(cwd: &Path, host: &Path) -> String {
    let host = host.to_string_lossy();
    for_tab(cwd)
        .path(&host)
        .unwrap_or_else(|| host.into_owned())
}

/// The argv of a terminal in `cwd` where its agents run: the backend's
/// login shell there; `None` on this computer. The user's home here (where
/// Setup opens its terminal) is the user's home there, not
/// `/mnt/c/Users/…`.
pub fn terminal(cwd: &Path) -> Option<Vec<String>> {
    let choice = for_tab(cwd);
    if dirs::home_dir().as_deref() == Some(cwd) {
        return choice.terminal("~");
    }
    choice.terminal(&reach(&choice, cwd).ok()?)
}

/// Read a file of the saved backend, `path` as the backend sees it: through
/// `\\wsl.localhost` for a WSL distro, with `cat` through a command.
/// Blocking.
pub fn read(choice: &Backend, path: &str) -> Option<String> {
    match choice {
        Backend::Local => std::fs::read_to_string(path).ok(),
        Backend::Wsl { .. } => std::fs::read_to_string(choice.host_path(path)).ok(),
        Backend::Command { .. } => run_in(choice, &["cat".to_string(), path.to_string()])
            .filter(|(ok, _)| *ok)
            .map(|(_, text)| text),
    }
}

/// Run `program` with `args` on `choice` with its login PATH: whether it
/// succeeded, and its output (stdout). Blocking, within the probe timeout.
pub fn run(choice: &Backend, program: &str, args: &[&str]) -> Option<(bool, String)> {
    run_with(choice, login_path(choice).as_deref(), program, args)
}

/// [`run`] with the PATH `path` (`None`: the backend's default one).
fn run_with(
    choice: &Backend,
    path: Option<&str>,
    program: &str,
    args: &[&str],
) -> Option<(bool, String)> {
    let mut argv = vec!["env".to_string()];
    argv.extend(path.map(|path| format!("PATH={path}")));
    argv.push(program.to_string());
    argv.extend(args.iter().map(|arg| arg.to_string()));
    run_in(choice, &argv)
}

/// The backend whose homes the app last pointed at ([`sync_homes`]).
static SYNCED: Mutex<Option<Backend>> = Mutex::new(None);

/// Held while the homes are being pointed at, so a reader that waits for
/// them ([`ensure_homes`]) waits for a sync in flight instead of asking
/// `gentle-shell --version` a second time.
static SYNCING: Mutex<()> = Mutex::new(());

/// The backend whose agent home `pi_rpc::resolve_homes` names: the one
/// [`use_home`] last pointed the app at, `None` for this computer's own.
/// Held while [`use_home`] points the app's homes and while
/// [`app_agent_home`] reads them, so a home is never paired with the owner
/// of another (lock order: this, then `pi_rpc`'s homes).
static HOMES_OF: Mutex<Option<Backend>> = Mutex::new(None);

/// Point the app at the saved backend's Gentle Shell homes ([`use_home`]).
/// Blocking: it asks `gentle-shell --version` there, unless gentle-ai
/// manages that install ([`managed_install`]).
pub fn sync_homes() {
    let _one = SYNCING.lock().unwrap_or_else(|e| e.into_inner());
    sync_homes_now();
}

/// [`sync_homes`], with [`SYNCING`] held by the caller.
fn sync_homes_now() {
    let choice = saved();
    let managed = match choice {
        Backend::Local => None,
        _ => managed_install(&choice),
    };
    let home = match choice {
        Backend::Local => None,
        // Its homes are known without running it.
        _ if managed.is_some() => None,
        _ => crate::features::setup::launcher_home(),
    };
    use_homes(&choice, managed.as_ref(), home.as_deref());
    if let Ok(mut synced) = SYNCED.lock() {
        *synced = Some(choice);
    }
}

/// [`sync_homes`] unless the app already reads the saved backend's homes,
/// so a screen that reads them never shows this computer's by mistake.
/// Blocking.
pub fn ensure_homes() {
    let _one = SYNCING.lock().unwrap_or_else(|e| e.into_inner());
    let current = SYNCED.lock().ok().and_then(|synced| synced.clone());
    if current.as_ref() != Some(&saved()) {
        sync_homes_now();
    }
}

/// The text of the agent home's `settings.json` where `choice` runs agents,
/// when this computer reads that home: its own for this computer, a WSL
/// distro's through `\\wsl.localhost` once the app points at it; `None`
/// otherwise (a command backend, another backend than the saved one, a
/// missing file). Blocking: waits for the saved backend's homes.
pub fn agent_settings(choice: &Backend) -> Option<String> {
    // Only this computer's home and a WSL distro's ([`use_home`]) are read
    // here: don't wait for a sync that can't make `choice`'s readable.
    if !matches!(choice, Backend::Local | Backend::Wsl { .. }) {
        return None;
    }
    if *choice == saved() {
        ensure_homes();
    }
    let homes_of = HOMES_OF.lock().ok()?.clone();
    let reads = match &homes_of {
        Some(backend) => backend == choice,
        None => *choice == Backend::Local,
    };
    if !reads {
        return None;
    }
    std::fs::read_to_string(pi_rpc::resolve_homes().agent.join("settings.json")).ok()
}

/// Use the Gentle Shell homes of `choice` as the app's when this computer
/// reaches them (a WSL distro's, through `\\wsl.localhost`), so
/// Configuration, sessions and usage read the files the agents use; this
/// computer's own otherwise. They are its managed install's
/// ([`managed_install`]), else those of `home`, the agent dir `gentle-shell
/// --version` names there ([`homes_there`]).
pub fn use_home(choice: &Backend, home: Option<&str>) {
    let managed = matches!(choice, Backend::Wsl { .. })
        .then(|| managed_install(choice))
        .flatten();
    use_homes(choice, managed.as_ref(), home);
}

/// [`use_home`] with `choice`'s managed install already looked up.
fn use_homes(choice: &Backend, managed: Option<&pi_rpc::ManagedInstall>, home: Option<&str>) {
    let homes = matches!(choice, Backend::Wsl { .. })
        .then(|| homes_there(choice, managed, home))
        .flatten()
        .filter(|homes| homes.agent.is_dir());
    let mut homes_of = HOMES_OF.lock().unwrap_or_else(PoisonError::into_inner);
    *homes_of = homes.is_some().then(|| choice.clone());
    pi_rpc::use_backend_homes(homes);
}

/// The homes in `choice` for [`use_home`], as this computer reads them. What
/// a WSL distro names (its launcher's answer, its managed install's
/// manifest) is confined to that distro's own share
/// ([`backend::confined_agent_home`]), so it never picks a path elsewhere for
/// this computer to touch: `None` then.
fn homes_there(
    choice: &Backend,
    managed: Option<&pi_rpc::ManagedInstall>,
    home: Option<&str>,
) -> Option<pi_rpc::Homes> {
    let here = |dir: &str| match choice {
        Backend::Wsl { .. } => backend::confined_agent_home(choice, dir).map(PathBuf::from),
        _ => Some(choice.host_path(dir).into()),
    };
    if let Some(managed) = managed {
        return Some(pi_rpc::Homes {
            agent: here(&managed.agent_there())?,
            config: here(&managed.config_there())?,
        });
    }
    here(home?).map(pi_rpc::backend_homes)
}

/// The agent home the app reads (`pi_rpc::resolve_homes`) and the backend it
/// belongs to, the distro the app is pointed at or this computer, read as
/// one snapshot once the app reads the saved backend's homes
/// ([`ensure_homes`]). Blocking: it may ask the saved backend.
pub fn app_agent_home() -> (PathBuf, Backend) {
    ensure_homes();
    let homes_of = HOMES_OF.lock().unwrap_or_else(PoisonError::into_inner);
    let agent = pi_rpc::resolve_homes().agent;
    (agent, homes_of.clone().unwrap_or(Backend::Local))
}

/// The agent home `choice` runs its agents with, as this computer reads it,
/// when it isn't the one `pi_rpc::resolve_homes` names: a WSL distro other
/// than the one the app is pointed at ([`use_home`], the saved backend's),
/// so a folder in that distro reads its own sessions. `None` when the homes
/// the app reads are `choice`'s already, or `choice`'s can't be read here
/// (this computer's is the app's own; a command backend's isn't reachable;
/// a distro whose `gentle-shell` is missing, names no home, doesn't answer
/// or names one this computer doesn't reach): callers keep `resolve_homes`'s
/// then. Each distro's `gentle-shell --version` is asked once while the app
/// runs when it answers, found or not, one caller asking at a time
/// ([`Probed`]); one that couldn't run or didn't finish in time (a distro
/// still booting) is asked again after [`UNKNOWN_COOLDOWN`], and a later
/// install there asks again ([`forget_paths`]). `homes_of` is the distro the
/// app is pointed at, from the snapshot the caller lists with
/// ([`app_agent_home`]). Blocking.
fn agent_home_for(choice: &Backend, homes_of: Option<&Backend>) -> Option<PathBuf> {
    agent_home_cached(
        &AGENT_HOMES,
        choice,
        homes_of,
        || reported_home(choice),
        |dir| found_dir(std::fs::metadata(dir)),
    )
}

/// Whether one metadata read (`meta`) found a folder: a missing path is no
/// folder; any other error (the share didn't answer) is unknown, not
/// absence, so it is passed on.
fn found_dir(meta: std::io::Result<std::fs::Metadata>) -> std::io::Result<bool> {
    match meta {
        Ok(meta) => Ok(meta.is_dir()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// How long a probe that couldn't run or finish (a distro still booting,
/// or hanging until its timeout) is left alone before it is asked again.
const UNKNOWN_COOLDOWN: Duration = Duration::from_secs(120);

/// Each WSL distro's own agent home ([`agent_home_for`]), found or not.
static AGENT_HOMES: LazyLock<Probed<Backend, Option<PathBuf>>> = LazyLock::new(Probed::new);

/// [`agent_home_for`] through `cache`: the distro the app is pointed at
/// (`homes_of`) and any other backend are never asked; a distro's definite
/// answer (none included) is kept, an unknown one asked again next time.
fn agent_home_cached(
    cache: &Probed<Backend, Option<PathBuf>>,
    choice: &Backend,
    homes_of: Option<&Backend>,
    named: impl FnOnce() -> Option<Option<String>>,
    exists: impl Fn(&Path) -> std::io::Result<bool>,
) -> Option<PathBuf> {
    if !matches!(choice, Backend::Wsl { .. }) || homes_of == Some(choice) {
        return None;
    }
    cache
        .get_or_probe_known(choice, || agent_home_with(choice, homes_of, named, exists))
        .flatten()
}

/// The agent home a folder on `choice` lists its sessions from, and the
/// backend that home belongs to, whose rules read its `sessionDir`: the
/// distro's own home when [`agent_home_for`] finds it, else `app` (the home
/// the app reads and its owner, one [`app_agent_home`] snapshot), which is
/// the distro the app is pointed at or this computer's. Blocking.
pub fn listing_home(choice: &Backend, app: &(PathBuf, Backend)) -> (PathBuf, Backend) {
    let (app_agent, app_owner) = app;
    let homes_of = matches!(app_owner, Backend::Wsl { .. }).then_some(app_owner);
    let own = agent_home_for(choice, homes_of);
    let owner = sessions_owner(choice, own.is_some(), homes_of);
    (own.unwrap_or_else(|| app_agent.clone()), owner)
}

/// Which backend's rules read the `sessionDir` of the home a folder on
/// `choice` lists from: `choice`'s when its own home was found (`own_home`),
/// else the owner of the home the app reads (`homes_of`, the distro it is
/// pointed at; none: this computer).
pub fn sessions_owner(choice: &Backend, own_home: bool, homes_of: Option<&Backend>) -> Backend {
    if own_home {
        choice.clone()
    } else {
        homes_of.cloned().unwrap_or(Backend::Local)
    }
}

/// [`agent_home_for`]'s rule: only a WSL distro the app isn't pointed at
/// (`homes_of`) has a home of its own to find, the one its launcher names
/// (`named`, as the distro spells it), when this computer reaches it inside
/// that distro's own share ([`backend::confined_agent_home`]): anything else
/// it names is never checked on disk. `Some(None)` when there is definitely
/// none (also a home outside the distro); `None` when the launcher's
/// answer is unknown (`named` gave none: it couldn't run or finish) or the
/// folder it names couldn't be checked (`exists` failed).
fn agent_home_with(
    choice: &Backend,
    homes_of: Option<&Backend>,
    named: impl FnOnce() -> Option<Option<String>>,
    exists: impl Fn(&Path) -> std::io::Result<bool>,
) -> Option<Option<PathBuf>> {
    if !matches!(choice, Backend::Wsl { .. }) || homes_of == Some(choice) {
        return Some(None);
    }
    let Some(dir) = named()? else {
        return Some(None);
    };
    let Some(host) = backend::confined_agent_home(choice, &dir) else {
        return Some(None);
    };
    let host = PathBuf::from(host);
    let found = exists(&host).ok()?;
    Some(found.then_some(host))
}

/// The agent home of `choice`'s managed install ([`managed_install`]), else
/// the one its `gentle-shell --version` names, as `choice` spells it
/// ([`reported_home_with`]); `Some(None)` with no launch at all for
/// `choice`. Asked as [`version_probe`] builds it, not through
/// [`launch_spec`], which also copies the app's files for an agent into the
/// backend: a copy that fails isn't an answer about the home. Run here rather
/// than through `pi_rpc::version_output`, whose cache is per launcher
/// program: every distro shares `wsl.exe`. Blocking.
fn reported_home(choice: &Backend) -> Option<Option<String>> {
    let Some(launch) = choice.launch("/") else {
        return Some(None);
    };
    let path = login_path(choice);
    let shell = path.is_some().then(|| shell(choice));
    // Its home is known without running it, and its launcher names none.
    if let Some(managed) = shell.as_ref().and_then(|shell| shell.managed.as_ref()) {
        return Some(Some(managed.agent_there()));
    }
    reported_home_with(
        || shell.and_then(|shell| shell.path),
        path.as_deref(),
        |path| {
            let argv = version_probe(launch, path);
            let (program, args) = argv.split_first()?;
            let mut command = pi_rpc::command(program);
            // This computer's PATH finds the launcher (wsl.exe); the backend's
            // travels as an argument.
            command
                .args(args)
                .env("PATH", pi_rpc::child_path())
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            pi_rpc::output_within(&mut command, Duration::from_secs(30))
        },
    )
}

/// The argv of `gentle-shell --version` through `launch` (a backend's, from
/// its root folder) with its login PATH `path`, as an agent tab's launch
/// starts it (`pi_rpc::remote_backend`) but without the files that launch
/// gives every agent.
fn version_probe(launch: Vec<String>, path: &str) -> Vec<String> {
    let mut argv = launch;
    argv.extend(["env", "GENTLE_SHELL_INTERACTIVE_HOST=1"].map(str::to_string));
    argv.push(format!("PATH={path}"));
    argv.extend(["gentle-shell", "--version"].map(str::to_string));
    argv
}

/// [`reported_home`]'s rule, from the backend's login PATH (`path`), where
/// `gentle-shell` is on it (`found`, asked only with that PATH known) and
/// its `--version` with it (`run`: whether it succeeded, and its output):
/// `None` when the login PATH is unknown (neither asked: the backend's
/// default PATH isn't the one agents get), or it couldn't start or didn't
/// finish within the timeout (a distro still booting): unknown;
/// `Some(None)` when only Windows' install is visible there (not run: agents
/// don't start it) or it ran and exited without one (a non-zero exit, no
/// `home` line).
fn reported_home_with(
    found: impl FnOnce() -> Option<String>,
    path: Option<&str>,
    run: impl FnOnce(&str) -> Option<(bool, String)>,
) -> Option<Option<String>> {
    let path = path?;
    if found().is_some_and(|found| backend::is_windows_file(&found)) {
        return Some(None);
    }
    let (ok, out) = run(path)?;
    Some(ok.then(|| backend::reported_agent_home(&out)).flatten())
}

/// What a backend's login shell sets up, once it printed its PATH. Not
/// `Debug`: a proxy's address may hold a password.
#[derive(Clone)]
struct Login {
    path: String,
    /// Its [`backend::LOGIN_VARS`].
    vars: Vec<(&'static str, String)>,
}

/// Each backend's [`Login`], asked once and kept once known ([`login`]).
static PATHS: LazyLock<Probed<Backend, Login>> = LazyLock::new(Probed::new);

/// Ask the login shells (and what their PATHs find) again: something was
/// installed there.
pub fn forget_paths() {
    PATHS.forget();
    SHELLS.forget();
    AGENT_HOMES.forget();
    if let Ok(mut versions) = VERSIONS.lock() {
        versions.clear();
    }
}

/// A backend's `gentle-shell` version and when it was asked.
type Asked = (Instant, Option<String>);

/// Each backend's [`Asked`] version: every `--version` there starts Node in
/// the backend.
static VERSIONS: LazyLock<Mutex<HashMap<Backend, Asked>>> = LazyLock::new(Mutex::default);

/// How old a backend's version may be before [`installed_shell_version`]
/// asks it again.
const RECHECK: Duration = Duration::from_secs(10 * 60);

/// The version of the `gentle-shell` `spec` runs on `choice`: cached per
/// launcher here, per backend there (Setup's checks ask again).
pub fn shell_version(choice: &Backend, spec: &pi_rpc::LaunchSpec) -> Option<String> {
    if *choice == Backend::Local {
        return pi_rpc::backend_version(spec);
    }
    if let Some((_, known)) = VERSIONS.lock().ok()?.get(choice) {
        return known.clone();
    }
    let version = pi_rpc::backend_version(spec);
    VERSIONS
        .lock()
        .ok()?
        .insert(choice.clone(), (Instant::now(), version.clone()));
    version
}

/// The version a tab started now on `choice` in `cwd` would run, to notice
/// Gentle Shell updated outside the app. Here the launcher's file stamp
/// keeps this to a few file reads until it changes; a backend is asked
/// again once its answer is [`RECHECK`] old. Blocking.
pub fn installed_shell_version(choice: &Backend, cwd: &Path) -> Option<String> {
    if *choice != Backend::Local {
        let mut versions = VERSIONS.lock().ok()?;
        if versions
            .get(choice)
            .is_some_and(|(asked, _)| asked.elapsed() >= RECHECK)
        {
            versions.remove(choice);
            drop(versions);
            // An update can move the launcher too.
            SHELLS.forget_one(choice);
        }
    }
    let spec = launch_spec(choice, cwd, &[], &[]).ok()?;
    shell_version(choice, &spec)
}

/// Whether Settings' update is replacing Gentle Shell right now: the change
/// on disk is its own, and it restarts the tabs when it ends.
static UPGRADING: AtomicBool = AtomicBool::new(false);

pub fn upgrading() -> bool {
    UPGRADING.load(Ordering::Relaxed)
}

/// Held while Settings' update runs; see [`upgrading`].
pub struct Upgrading(());

impl Upgrading {
    pub fn begin() -> Self {
        UPGRADING.store(true, Ordering::Relaxed);
        Self(())
    }
}

impl Drop for Upgrading {
    fn drop(&mut self) {
        UPGRADING.store(false, Ordering::Relaxed);
    }
}

/// The backend's [`Login`], asked once per backend and kept. A probe that
/// couldn't run, finish or print a PATH (a distro still booting) is
/// unknown: asked again after [`UNKNOWN_COOLDOWN`]
/// ([`Probed::get_or_probe_known`]), by tab starts and agent-home probes
/// alike.
fn login(choice: &Backend) -> Option<Login> {
    login_in(&PATHS, choice, Instant::now, || {
        let (_, out) = run_in(choice, &backend::path_probe())?;
        Some(Login {
            path: backend::parse_path_probe(&out)?,
            vars: backend::parse_login_vars(&out),
        })
    })
}

/// [`login`] through `cache` on the clock `now`.
fn login_in(
    cache: &Probed<Backend, Login>,
    choice: &Backend,
    now: impl Fn() -> Instant,
    probe: impl FnOnce() -> Option<Login>,
) -> Option<Login> {
    cache.get_or_probe_known_at(choice, now, probe)
}

/// The backend's login PATH ([`login`]).
fn login_path(choice: &Backend) -> Option<String> {
    login(choice).map(|login| login.path)
}

/// Run `argv` on `choice` from its root folder, within [`PROBE_TIMEOUT`]:
/// whether it succeeded, and its output.
fn run_in(choice: &Backend, argv: &[String]) -> Option<(bool, String)> {
    let mut launch = choice.launch("/")?;
    launch.extend(argv.iter().cloned());
    let (program, args) = launch.split_first()?;
    let mut command = pi_rpc::command(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    pi_rpc::output_within(&mut command, PROBE_TIMEOUT)
}

/// Where `gentle-shell` is on `choice`'s login PATH; in WSL it may be a
/// Windows install seen through interop ([`backend::is_windows_file`]).
pub fn gentle_shell_path(choice: &Backend) -> Option<String> {
    shell_path_with(choice, login_path(choice).as_deref())
}

/// [`gentle_shell_path`] with the PATH `path` (`None`: the backend's
/// default one).
fn shell_path_with(choice: &Backend, path: Option<&str>) -> Option<String> {
    run_with(choice, path, "sh", &["-c", "command -v gentle-shell"])
        .filter(|(ok, _)| *ok)
        .map(|(_, out)| out.trim().to_string())
        .filter(|path| !path.is_empty())
}

/// Whether `choice` has its own `gentle-shell` (a Windows one reached
/// through WSL interop doesn't count).
pub fn has_gentle_shell(choice: &Backend) -> bool {
    gentle_shell_path(choice).is_some_and(|path| !backend::is_windows_file(&path))
}

/// This computer's WSL distros (`wsl.exe --list --verbose`); empty without
/// WSL, and anywhere but Windows.
pub fn wsl_distros() -> Vec<Distro> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut command = pi_rpc::command("wsl.exe");
    command
        .args(["--list", "--verbose"])
        // UTF-8 output on current WSL; `parse_distros` copes with UTF-16 too.
        .env("WSL_UTF8", "1")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    pi_rpc::output_within(&mut command, PROBE_TIMEOUT)
        .filter(|(ok, _)| *ok)
        .map(|(_, out)| backend::parse_distros(&out))
        .unwrap_or_default()
}

/// A per-backend cache of a probe asked once ([`login_path`], [`own_shell`]).
/// Single-flight: a caller that finds a probe in flight waits for it and
/// reads its answer instead of asking again. `known` is only held briefly,
/// never across a probe, so [`Probed::forget`] never waits on one; an answer
/// from a probe started before a forget is returned but not kept.
struct Probed<K, V> {
    /// One lock per key, held across check, probe and insert, so callers
    /// asking the same key share one probe and other keys don't wait on it.
    probing: Mutex<HashMap<K, Arc<Mutex<()>>>>,
    known: Mutex<HashMap<K, V>>,
    /// When a probe last came back unknown ([`Probed::get_or_probe_known`]),
    /// per key: callers within the cooldown take that answer, those queued
    /// behind it included, instead of probing again.
    unknown: Mutex<HashMap<K, Instant>>,
    /// Bumped by [`Probed::forget`], with `known` held.
    generation: AtomicU64,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Probed<K, V> {
    fn new() -> Self {
        Self {
            probing: Mutex::default(),
            known: Mutex::default(),
            unknown: Mutex::default(),
            generation: AtomicU64::new(0),
        }
    }

    /// `key`'s kept answer, else `probe`'s (kept). Blocking only while
    /// another caller probes the same key.
    fn get_or_probe(&self, key: &K, probe: impl FnOnce() -> V) -> V {
        self.get_or_probe_or(key, || Ok::<V, std::convert::Infallible>(probe()))
            .unwrap_or_else(|never| match never {})
    }

    /// [`Probed::get_or_probe`] for a probe that may decline (`Err`): that
    /// outcome is passed on and nothing is kept.
    fn get_or_probe_or<E>(&self, key: &K, probe: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        if let Some(known) = self.known().get(key) {
            return Ok(known.clone());
        }
        let slot = self
            .probing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_default()
            .clone();
        let _one = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = self.known().get(key) {
            return Ok(known.clone());
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let found = probe()?;
        let mut known = self.known();
        if self.generation.load(Ordering::SeqCst) == generation {
            known.insert(key.clone(), found.clone());
        }
        Ok(found)
    }

    /// [`Probed::get_or_probe`] for a probe that may not know (`None`: it
    /// couldn't run, or didn't finish in time). A known answer is kept; an
    /// unknown one is kept for [`UNKNOWN_COOLDOWN`] and then asked again, so
    /// a backend that keeps hanging costs one probe per cooldown, and the
    /// callers that queued behind that probe take its answer rather than each
    /// running their own. Callers share one probe at a time.
    fn get_or_probe_known(&self, key: &K, probe: impl FnOnce() -> Option<V>) -> Option<V> {
        self.get_or_probe_known_at(key, Instant::now, probe)
    }

    /// [`Probed::get_or_probe_known`] on the clock `now`.
    fn get_or_probe_known_at(
        &self,
        key: &K,
        now: impl Fn() -> Instant,
        probe: impl FnOnce() -> Option<V>,
    ) -> Option<V> {
        let settled = |this: &Self| -> Option<Option<V>> {
            if let Some(known) = this.known().get(key) {
                return Some(Some(known.clone()));
            }
            let unknown = this.unknown.lock().unwrap_or_else(PoisonError::into_inner);
            unknown
                .get(key)
                .is_some_and(|at| now().saturating_duration_since(*at) < UNKNOWN_COOLDOWN)
                .then_some(None)
        };
        if let Some(answer) = settled(self) {
            return answer;
        }
        let slot = self
            .probing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_default()
            .clone();
        let _one = slot.lock().unwrap_or_else(PoisonError::into_inner);
        // The probe this caller waited for has answered: known or, within
        // the cooldown, unknown.
        if let Some(answer) = settled(self) {
            return answer;
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let found = probe();
        let mut known = self.known();
        if self.generation.load(Ordering::SeqCst) == generation {
            let mut unknown = self.unknown.lock().unwrap_or_else(PoisonError::into_inner);
            match &found {
                Some(found) => {
                    known.insert(key.clone(), found.clone());
                    unknown.remove(key);
                }
                None => {
                    unknown.insert(key.clone(), now());
                }
            }
        }
        found
    }

    /// Ask `key` again next time; a probe in flight now (of any key) isn't
    /// kept, which only costs that key one more probe.
    fn forget_one(&self, key: &K) {
        let mut known = self.known();
        self.generation.fetch_add(1, Ordering::SeqCst);
        known.remove(key);
        self.unknown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    /// Ask again next time; a probe in flight now isn't kept.
    fn forget(&self) {
        let mut known = self.known();
        self.generation.fetch_add(1, Ordering::SeqCst);
        known.clear();
        self.unknown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<K, V>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// gentle-ai's managed install in a backend, with its root at `root`.
#[cfg(test)]
pub(crate) fn managed_at(root: &str) -> pi_rpc::ManagedInstall {
    pi_rpc::ManagedInstall::in_backend("/bin/gentle-shell", |_, args| {
        Some(match args {
            ["/bin/gentle-shell"] => {
                format!("exec '{root}/supervisor' shell launch '{root}' gentle-shell")
            }
            [_] => format!(
                r#"{root}
{{"Schema":"gentle-shell-user-install/v1","Destination":"{root}","Mode":"separate"}}"#
            ),
            _ => String::new(),
        })
    })
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;

    const ROOT: &str = "/home/ana/.local/share/gentle-shell/install";

    /// The install's own Node starts the launcher, with its folders before
    /// the login PATH whether `env` sets it or WSL's shims do.
    #[test]
    fn a_backends_managed_install_is_launched_with_its_own_node_and_path() {
        let env = [("K".to_string(), "V".to_string())];
        for choice in [
            Backend::Wsl {
                distro: "managed-launch-test".into(),
            },
            Backend::Command {
                prefix: vec!["managed-launch-test".into()],
            },
        ] {
            // Known answers: nothing is asked of a backend.
            PATHS.get_or_probe(&choice, || Login {
                path: "/usr/bin:/bin".into(),
                vars: Vec::new(),
            });
            SHELLS.get_or_probe(&choice, || Shell {
                path: Some("/home/ana/.local/bin/gentle-shell".into()),
                managed: Some(managed_at(ROOT)),
            });
            let spec = launch_spec(&choice, Path::new("/"), &env, &[]).unwrap();
            assert!(spec.managed_by_gentle_ai(), "{choice:?}");
            let node = format!("{ROOT}/runtime/node/bin/node");
            let node = spec.args.iter().position(|arg| *arg == node).unwrap();
            assert_eq!(spec.args[node + 2..][..2], ["--mode", "rpc"]);
            assert!(spec.args[..node].iter().any(|arg| arg == "K=V"));
            let path =
                format!("{ROOT}/runtime/node/bin:{ROOT}/runtime/codegraph/bin:/usr/bin:/bin");
            assert_eq!(
                spec.args
                    .iter()
                    .filter(|arg| arg.trim_start_matches("PATH=") == path)
                    .count(),
                1,
                "{:?}",
                spec.args
            );
        }
    }

    /// From the login shell to the agent, both through a stand-in for
    /// `wsl.exe` that, like it, lets in only what `WSLENV` names: the agent
    /// gets the proxy and certificate variables, and no command line shows
    /// their values. A command's launcher forwards no environment, so there
    /// they stay out.
    #[cfg(unix)]
    #[test]
    fn a_wsl_agent_gets_the_login_shells_proxy_and_certificates() {
        let home = std::env::temp_dir().join(format!("gsg-wsl-login-{}", std::process::id()));
        std::fs::create_dir_all(home.join("bin")).unwrap();
        // Run as `gentle-shell`, a plain shell says what the agent was given.
        std::os::unix::fs::symlink("/bin/sh", home.join("bin/gentle-shell")).unwrap();
        std::fs::write(
            home.join(".profile"),
            r#"echo Welcome
export PATH="$HOME/bin:$PATH" SOMETHING_ELSE=private
export HTTPS_PROXY='http://ana:s3cr3t@upper:1' https_proxy='http://ana:s3cr3t@lower:2'
export NO_PROXY='localhost, "a=b"
.corp' NODE_EXTRA_CA_CERTS='/corp ca.pem'
"#,
        )
        .unwrap();
        let wsl = home.join("wsl.sh");
        std::fs::write(
            &wsl,
            r#"home=${0%/*}
while [ "$1" != --exec ]; do shift; done; shift
for entry in $(echo "$WSLENV" | tr : ' '); do
    name=${entry%%/*}; eval "set -- \"$name=\$$name\" \"\$@\""
done
exec env -i HOME="$home" SHELL=/bin/sh PATH=/usr/bin:/bin WSLENV="$WSLENV" "$@"
"#,
        )
        .unwrap();
        let through_wsl = |args: &[String], env: &[(String, std::ffi::OsString)]| {
            let out = Command::new("/bin/sh")
                .arg(&wsl)
                .args(args)
                .env_remove("WSLENV")
                .envs(env.iter().map(|(name, value)| (name, value)))
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        let choice = Backend::Wsl {
            distro: "login-vars-test".into(),
        };
        let mut probe = choice.launch("/").unwrap();
        probe.extend(backend::path_probe());
        let out = through_wsl(&probe[1..], &[]);
        let known = |choice: &Backend| {
            PATHS.get_or_probe(choice, || Login {
                path: backend::parse_path_probe(&out).unwrap(),
                vars: backend::parse_login_vars(&out),
            });
            SHELLS.get_or_probe(choice, || Shell {
                path: Some("/bin/gentle-shell".into()),
                managed: None,
            });
        };
        known(&choice);
        let mut spec = launch_spec(&choice, Path::new("/"), &[], &[]).unwrap();
        assert!(!spec.args.concat().contains("s3cr3t"), "{:?}", spec.args);
        let mode = spec.args.iter().position(|arg| arg == "--mode").unwrap();
        spec.args.truncate(mode);
        spec.args.extend([
            "-c".to_string(),
            r#"printf '%s|' "$HTTPS_PROXY" "$https_proxy" "$NO_PROXY" "$NODE_EXTRA_CA_CERTS" \
                "${HTTP_PROXY-unset}" "${SOMETHING_ELSE-unset}" "${GENTLE_LOGIN_VAR_0-unset}""#
                .to_string(),
        ]);
        let agent = through_wsl(&spec.args, &spec.env);

        let command = Backend::Command {
            prefix: vec!["login-vars-test".into()],
        };
        known(&command);
        let elsewhere = launch_spec(&command, Path::new("/"), &[], &[]).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(
            agent,
            "http://ana:s3cr3t@upper:1|http://ana:s3cr3t@lower:2|localhost, \"a=b\"\n.corp|\
             /corp ca.pem|unset|unset|unset|"
        );
        assert!(elsewhere.env.is_empty());
        assert!(!elsewhere.args.concat().contains("s3cr3t"));
    }

    /// A managed install's homes are its own whether or not its `--version`
    /// answered; any other's follow the agent dir it names.
    #[test]
    fn a_managed_installs_homes_need_no_version() {
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let share = r"\\wsl.localhost\Ubuntu\home\ana\.local\share\gentle-shell\install";
        let managed = managed_at(ROOT);
        for home in [None, Some("/home/ana/.pi/agent")] {
            assert_eq!(
                homes_there(&wsl, Some(&managed), home),
                Some(pi_rpc::Homes {
                    agent: format!(r"{share}\agent").into(),
                    config: format!(r"{share}\config").into(),
                })
            );
        }
        assert_eq!(homes_there(&wsl, None, None), None);
        // A command's paths are read as they are: no share is looked up here.
        let command = Backend::Command {
            prefix: vec!["orb".into()],
        };
        assert_eq!(
            homes_there(&command, None, Some("/home/ana/.pi/agent")).map(|homes| homes.agent),
            Some("/home/ana/.pi/agent".into())
        );
    }

    /// gentle-ai's managed install is kept with the login PATH that found it;
    /// one found with the default PATH serves that call alone.
    #[test]
    fn a_managed_install_found_with_the_default_path_is_never_kept() {
        let cache: Probed<Backend, Shell> = Probed::new();
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let found = || Shell {
            path: Some("/bin/gentle-shell".into()),
            managed: Some(managed_at(ROOT)),
        };
        let shell = own_shell_in(&cache, &wsl, || None, |_| found());
        assert!(shell.managed.is_some());
        let npm = own_shell_in(
            &cache,
            &wsl,
            || Some("/usr/bin".into()),
            |path| Shell {
                path: path.map(|path| format!("{path}/gentle-shell")),
                managed: None,
            },
        );
        assert_eq!(npm.path.as_deref(), Some("/usr/bin/gentle-shell"));
        assert!(npm.managed.is_none());
        let kept = own_shell_in(&cache, &wsl, || panic!("asked"), |_| panic!("asked"));
        assert_eq!(kept.path, npm.path);
        assert!(kept.managed.is_none());
    }

    /// Another distro's managed install gives its agent home without its
    /// launcher being run, which names none.
    #[test]
    fn another_distros_managed_install_names_its_agent_home() {
        let wsl = Backend::Wsl {
            distro: "managed-home-test".into(),
        };
        // Known answers: nothing is asked of a backend.
        PATHS.get_or_probe(&wsl, || Login {
            path: "/usr/bin:/bin".into(),
            vars: Vec::new(),
        });
        SHELLS.get_or_probe(&wsl, || Shell {
            path: Some("/home/ana/.local/bin/gentle-shell".into()),
            managed: Some(managed_at(ROOT)),
        });
        assert_eq!(reported_home(&wsl), Some(Some(format!("{ROOT}/agent"))));
    }

    /// What a distro names outside its own share, its launcher or its managed
    /// install's manifest, is never one of the app's homes.
    #[test]
    fn homes_named_outside_their_distro_are_not_used() {
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        for outside in ["/mnt/c/Users/ana/install", "/home/ana/../../evil"] {
            assert_eq!(homes_there(&wsl, None, Some(outside)), None);
            let managed = managed_at(outside);
            // Its launcher's answer doesn't stand in for it.
            let home = Some("/home/ana/.pi/agent");
            assert_eq!(homes_there(&wsl, Some(&managed), home), None);
        }
    }

    /// Only a WSL distro whose home the app isn't already pointed at has an
    /// agent home of its own to find: its launcher names it as the distro
    /// spells it, and it is used when this computer reaches it. Otherwise
    /// (this computer, a command, the distro the app reads already, nothing
    /// named, a folder not there) there is definitely none; a launcher that
    /// didn't run or finish, or a folder this computer couldn't check, leaves
    /// the answer unknown (`None`).
    #[test]
    fn only_another_wsl_distro_has_its_own_agent_home() {
        let ubuntu = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let named = || Some(Some("/home/me/.gentle-shell/agent".to_string()));
        let there = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me\.gentle-shell\agent");
        let exists = |path: &Path| Ok(path == there);
        assert_eq!(
            agent_home_with(&ubuntu, None, named, exists),
            Some(Some(there.clone()))
        );
        let debian = Backend::Wsl {
            distro: "Debian".into(),
        };
        assert_eq!(
            agent_home_with(&ubuntu, Some(&debian), named, exists),
            Some(Some(there.clone()))
        );
        assert_eq!(
            agent_home_with(&ubuntu, Some(&ubuntu), || panic!("asked"), exists),
            Some(None)
        );
        assert_eq!(
            agent_home_with(&ubuntu, None, || Some(None), exists),
            Some(None)
        );
        assert_eq!(
            agent_home_with(&ubuntu, None, named, |_| Ok(false)),
            Some(None)
        );
        // The share failed while the folder was checked: unknown, not none.
        assert_eq!(
            agent_home_with(&ubuntu, None, named, |_| Err(std::io::Error::other(
                "the share didn't answer"
            ))),
            None
        );
        assert_eq!(agent_home_with(&ubuntu, None, || None, exists), None);
        // The folder is checked with one metadata read: a folder is found; a
        // file or a missing path is none; any other error is unknown (`Err`),
        // never none.
        assert!(found_dir(std::fs::metadata(std::env::temp_dir())).unwrap());
        assert!(!found_dir(std::fs::metadata(std::env::current_exe().unwrap())).unwrap());
        assert!(!found_dir(Err(std::io::Error::from(std::io::ErrorKind::NotFound))).unwrap());
        assert!(found_dir(Err(std::io::Error::other("the share didn't answer"))).is_err());
        for other in [
            Backend::Local,
            Backend::Command {
                prefix: vec!["orb".into()],
            },
        ] {
            assert_eq!(
                agent_home_with(&other, None, || panic!("asked"), exists),
                Some(None)
            );
        }
    }

    /// A home the distro's launcher reports outside that distro's own
    /// share (another host's share, a drive, a relative path, another
    /// distro's share, a `..` escape) is no home from a completed probe, and
    /// this computer never checks it on disk.
    #[test]
    fn a_reported_home_outside_its_distro_is_never_touched() {
        let ubuntu = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        for reported in [
            r"\\evil\share",
            "//host/x",
            r"C:\Users\me\.gentle-shell\agent",
            "home/me/.gentle-shell/agent",
            "/home/me/../../evil",
            r"\\wsl.localhost\Debian\home\me\.gentle-shell\agent",
        ] {
            let named = || Some(Some(reported.to_string()));
            assert_eq!(
                agent_home_with(
                    &ubuntu,
                    None,
                    named,
                    |path: &Path| -> std::io::Result<bool> {
                        panic!("checked {} on disk", path.display())
                    }
                ),
                Some(None),
                "{reported}"
            );
        }
    }

    /// A distro's agent home is asked with `gentle-shell --version` alone,
    /// through the distro's launch with its login PATH: nothing the app gives
    /// an agent (its instructions, its extensions) is copied in for it, so a
    /// copy that fails can't turn into an answer, and no copy (up to
    /// [`COPY_TIMEOUT`] each) runs outside the probe's own time limits.
    #[test]
    fn the_agent_home_probe_stages_nothing() {
        let ubuntu = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let argv = version_probe(ubuntu.launch("/").unwrap(), "/usr/bin:/bin");
        assert!(
            !argv.iter().any(|arg| arg == "--extension"
                || arg == "--append-system-prompt"
                || arg.contains(".cache/gentle-shell-gpui")),
            "staged files in {argv:?}"
        );
        assert_eq!(
            argv,
            [
                "wsl.exe",
                "-d",
                "Ubuntu",
                "--cd",
                "/",
                "--exec",
                "env",
                "GENTLE_SHELL_INTERACTIVE_HOST=1",
                "PATH=/usr/bin:/bin",
                "gentle-shell",
                "--version",
            ]
        );
    }

    /// What a distro's `gentle-shell --version` says about its agent home:
    /// only Windows' `gentle-shell` visible there (never run), a non-zero exit
    /// or no `home` line are definitely none; a probe that couldn't start or
    /// finish is unknown, asked again after the cooldown.
    #[test]
    fn only_a_completed_probe_says_a_distro_has_no_agent_home() {
        let windows = || Some("/mnt/c/Users/me/AppData/Roaming/npm/gentle-shell".to_string());
        let path = Some("/usr/bin:/bin");
        assert_eq!(
            reported_home_with(windows, path, |_| panic!("ran Windows' gentle-shell")),
            Some(None)
        );
        let own = || Some("/home/me/.local/bin/gentle-shell".to_string());
        assert_eq!(reported_home_with(own, path, |_| None), None);
        assert_eq!(reported_home_with(|| None, path, |_| None), None);
        assert_eq!(
            reported_home_with(own, path, |_| Some((false, String::new()))),
            Some(None)
        );
        assert_eq!(
            reported_home_with(own, path, |_| Some((true, "gentle-shell 4.7.0\n".into()))),
            Some(None)
        );
        assert_eq!(
            reported_home_with(own, path, |ran| {
                assert_eq!(ran, "/usr/bin:/bin");
                Some((
                    true,
                    "gentle-shell 4.7.0\nhome isolated /home/me/.gentle-shell/agent\n".into(),
                ))
            }),
            Some(Some("/home/me/.gentle-shell/agent".into()))
        );
    }

    /// A distro whose login PATH is unknown (still booting, or its probe
    /// timed out) isn't asked with its default PATH, which may not find the
    /// `gentle-shell` agents run: its home is unknown, asked again after the
    /// cooldown, never cached as none.
    #[test]
    fn an_unknown_login_path_leaves_a_distros_agent_home_unknown() {
        // Where `gentle-shell` is isn't asked either: with the default
        // PATH it may find another one (Windows' through interop) and refuse
        // a home the login PATH would find.
        let unasked =
            || -> Option<String> { panic!("looked gentle-shell up with the default PATH") };
        assert_eq!(
            reported_home_with(unasked, None, |_| panic!("ran with the default PATH")),
            None
        );
    }

    /// Where `gentle-shell` is in a backend is kept only when it was
    /// looked up on the backend's login PATH; with that PATH unknown the
    /// default PATH's answer is used once, never kept as the login PATH's.
    #[test]
    fn a_shell_found_with_the_default_path_is_never_kept() {
        let cache: Probed<Backend, Option<String>> = Probed::new();
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let windows = "/mnt/c/npm/gentle-shell".to_string();
        let own = "/home/me/.local/bin/gentle-shell".to_string();
        let found = own_shell_in(
            &cache,
            &wsl,
            || None,
            |path| {
                assert_eq!(path, None);
                Some(windows.clone())
            },
        );
        assert_eq!(found.as_deref(), Some(windows.as_str()));
        let found = own_shell_in(
            &cache,
            &wsl,
            || Some("/usr/bin".into()),
            |path| {
                assert_eq!(path, Some("/usr/bin"));
                Some(own.clone())
            },
        );
        assert_eq!(found.as_deref(), Some(own.as_str()));
        // The login PATH's answer is kept.
        let found = own_shell_in(
            &cache,
            &wsl,
            || Some("/usr/bin".into()),
            |_| panic!("asked again"),
        );
        assert_eq!(found.as_deref(), Some(own.as_str()));
    }

    /// A lookup made with a login PATH read before the cache was
    /// forgotten (an installation recheck, [`forget_paths`]) is returned to
    /// its caller but never kept: the next call looks `gentle-shell` up again.
    #[test]
    fn a_shell_found_with_a_path_read_before_a_forget_is_not_kept() {
        let cache: Probed<Backend, Option<String>> = Probed::new();
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let stale = "/mnt/c/npm/gentle-shell".to_string();
        let fresh = "/home/me/.local/bin/gentle-shell".to_string();
        // The login PATH is read, then an installation recheck forgets the
        // cache before the lookup with that PATH comes back.
        let found = own_shell_in(
            &cache,
            &wsl,
            || {
                let path = Some("/old".to_string());
                cache.forget();
                path
            },
            |path| {
                assert_eq!(path, Some("/old"));
                Some(stale.clone())
            },
        );
        assert_eq!(found.as_deref(), Some(stale.as_str()));
        let asked = AtomicUsize::new(0);
        let found = own_shell_in(
            &cache,
            &wsl,
            || Some("/new".into()),
            |path| {
                asked.fetch_add(1, Ordering::SeqCst);
                assert_eq!(path, Some("/new"));
                Some(fresh.clone())
            },
        );
        assert_eq!(found.as_deref(), Some(fresh.as_str()));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // The fresh answer is kept.
        let found = own_shell_in(
            &cache,
            &wsl,
            || Some("/new".into()),
            |_| panic!("asked again"),
        );
        assert_eq!(found.as_deref(), Some(fresh.as_str()));
    }

    /// A folder without a home of its own lists from the app's home with that
    /// home's owner, both from the caller's one snapshot, never the owner the
    /// app is pointed at by the time it lists; the distro the snapshot names
    /// is never asked for a home of its own.
    #[test]
    fn a_folder_lists_from_the_app_home_with_the_owner_of_that_snapshot() {
        let debian = Backend::Wsl {
            distro: "Debian".into(),
        };
        let app = (
            PathBuf::from(r"\\wsl.localhost\Debian\home\me\.gentle-shell\agent"),
            debian.clone(),
        );
        assert_eq!(listing_home(&Backend::Local, &app), app);
        assert_eq!(listing_home(&debian, &app), app);
        let local = (
            PathBuf::from("/home/me/.gentle-shell/agent"),
            Backend::Local,
        );
        assert_eq!(listing_home(&Backend::Local, &local), local);
    }

    /// A home's `sessionDir` reads with the rules of the backend whose home it
    /// is: the folder's distro when its own home was found, else the home the
    /// app reads, which is the distro the app is pointed at, or this computer's.
    #[test]
    fn a_home_is_read_by_the_backend_it_belongs_to() {
        let ubuntu = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let debian = Backend::Wsl {
            distro: "Debian".into(),
        };
        assert_eq!(sessions_owner(&ubuntu, true, None), ubuntu);
        assert_eq!(sessions_owner(&ubuntu, true, Some(&debian)), ubuntu);
        // The distro's probe failed: the app's home is this computer's.
        assert_eq!(sessions_owner(&ubuntu, false, None), Backend::Local);
        // ... or the distro the app is pointed at.
        assert_eq!(sessions_owner(&ubuntu, false, Some(&debian)), debian);
        assert_eq!(sessions_owner(&ubuntu, false, Some(&ubuntu)), ubuntu);
        assert_eq!(sessions_owner(&Backend::Local, false, None), Backend::Local);
    }

    /// A distro's definite answer is kept while the app runs, found or not
    /// (no `gentle-shell`, no `home` line, a folder not there): it is asked
    /// once. A launcher that couldn't run or didn't finish in time (a distro
    /// still booting) is left alone for [`UNKNOWN_COOLDOWN`] (asked again
    /// after it: `an_unknown_answer_cools_down_before_it_is_asked_again`).
    /// The distro the app is pointed at, or another backend, is never asked.
    #[test]
    fn a_distros_agent_home_waits_out_an_unknown_answer_and_keeps_a_definite_one() {
        let ubuntu = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let asking = |answer: Option<Option<String>>, asked: &AtomicUsize| {
            asked.fetch_add(1, Ordering::SeqCst);
            answer
        };
        let cache = Probed::<Backend, Option<PathBuf>>::new();
        let asked = AtomicUsize::new(0);
        for _ in 0..3 {
            let answer =
                agent_home_cached(&cache, &ubuntu, None, || asking(None, &asked), |_| Ok(true));
            assert_eq!(answer, None);
        }
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "an unknown answer isn't asked again within the cooldown"
        );
        cache.forget();
        let asked = AtomicUsize::new(0);
        for _ in 0..3 {
            let answer = agent_home_cached(
                &cache,
                &ubuntu,
                None,
                || asking(Some(None), &asked),
                |_| Ok(true),
            );
            assert_eq!(answer, None);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "a definite none is kept");
        assert_eq!(
            agent_home_cached(
                &cache,
                &ubuntu,
                Some(&ubuntu),
                || panic!("asked"),
                |_| Ok(true)
            ),
            None
        );
        assert_eq!(
            agent_home_cached(
                &cache,
                &Backend::Local,
                None,
                || panic!("asked"),
                |_| Ok(true)
            ),
            None
        );
        cache.forget();
        let asked = AtomicUsize::new(0);
        let found = || asking(Some(Some("/home/me/.gentle-shell/agent".into())), &asked);
        for _ in 0..2 {
            assert_eq!(
                agent_home_cached(&cache, &ubuntu, None, found, |_| Ok(true)),
                Some(PathBuf::from(
                    r"\\wsl.localhost\Ubuntu\home\me\.gentle-shell\agent"
                ))
            );
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "a found home is kept");
    }

    /// A probe that doesn't know is left alone for [`UNKNOWN_COOLDOWN`]:
    /// within it the next caller gets "unknown" without asking, after it the
    /// probe is asked again; a known answer is kept, and `forget` clears both.
    #[test]
    fn an_unknown_answer_cools_down_before_it_is_asked_again() {
        let cache = Probed::<&str, u8>::new();
        let start = Instant::now();
        let at = |secs: u64| move || start + Duration::from_secs(secs);
        let asked = AtomicUsize::new(0);
        let unknown = || {
            asked.fetch_add(1, Ordering::SeqCst);
            None
        };
        assert_eq!(cache.get_or_probe_known_at(&"wsl", at(0), unknown), None);
        assert_eq!(cache.get_or_probe_known_at(&"wsl", at(60), unknown), None);
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "not asked within the cooldown"
        );
        let later = UNKNOWN_COOLDOWN.as_secs() + 1;
        assert_eq!(
            cache.get_or_probe_known_at(&"wsl", at(later), unknown),
            None
        );
        assert_eq!(asked.load(Ordering::SeqCst), 2, "asked again after it");
        cache.forget();
        assert_eq!(
            cache.get_or_probe_known_at(&"wsl", at(later + 1), || Some(7)),
            Some(7),
            "forget clears the cooldown"
        );
        assert_eq!(
            cache.get_or_probe_known_at(&"wsl", at(later + 999), || panic!("asked")),
            Some(7)
        );
    }

    /// A login PATH probe that couldn't run or finish (a distro still
    /// booting, a timeout) is unknown, not an answer: it is left alone for
    /// [`UNKNOWN_COOLDOWN`] and asked again after it, so a distro's agent home
    /// asked after the cooldown gets a fresh login PATH; a known one is kept.
    #[test]
    fn an_unknown_login_path_is_asked_again_after_the_cooldown() {
        let ubuntu = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let cache = Probed::new();
        let start = Instant::now();
        let at = |secs: u64| move || start + Duration::from_secs(secs);
        let asked = AtomicUsize::new(0);
        let unknown = || {
            asked.fetch_add(1, Ordering::SeqCst);
            None
        };
        assert!(login_in(&cache, &ubuntu, at(0), unknown).is_none());
        assert!(login_in(&cache, &ubuntu, at(60), unknown).is_none());
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "not asked within the cooldown"
        );
        let later = UNKNOWN_COOLDOWN.as_secs() + 1;
        assert_eq!(
            login_in(&cache, &ubuntu, at(later), || Some(Login {
                path: "/usr/bin".into(),
                vars: Vec::new(),
            }))
            .map(|login| login.path)
            .as_deref(),
            Some("/usr/bin"),
            "asked again after the cooldown"
        );
        assert_eq!(
            login_in(&cache, &ubuntu, at(later + 999), || panic!("asked"))
                .map(|login| login.path)
                .as_deref(),
            Some("/usr/bin"),
            "a known login PATH is kept"
        );
    }

    /// Callers that queued behind a probe which came back unknown take its
    /// result instead of each running a probe of their own in turn. A caller
    /// arriving after it finished gets the same answer from the cooldown, so
    /// the outcome doesn't depend on when the second caller got to the lock.
    #[test]
    fn callers_queued_behind_an_unknown_probe_take_its_result() {
        let cache = Arc::new(Probed::<&str, u8>::new());
        let asked = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let first = {
            let (cache, asked, started, release) = (
                cache.clone(),
                asked.clone(),
                started.clone(),
                release.clone(),
            );
            std::thread::spawn(move || {
                cache.get_or_probe_known(&"wsl", || {
                    asked.fetch_add(1, Ordering::SeqCst);
                    started.wait();
                    release.wait();
                    None
                })
            })
        };
        started.wait();
        let waiters: Vec<_> = (0..3)
            .map(|_| {
                let (cache, asked) = (cache.clone(), asked.clone());
                std::thread::spawn(move || {
                    cache.get_or_probe_known(&"wsl", || {
                        asked.fetch_add(1, Ordering::SeqCst);
                        None
                    })
                })
            })
            .collect();
        // Give the waiters time to queue on the probe's slot (either way the
        // assertions hold: see the doc).
        std::thread::sleep(Duration::from_millis(50));
        release.wait();
        assert_eq!(first.join().unwrap(), None);
        for waiter in waiters {
            assert_eq!(waiter.join().unwrap(), None);
        }
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "one probe for every caller"
        );
    }

    #[test]
    fn a_known_answer_does_not_wait_for_another_backends_probe() {
        let cache = Arc::new(Probed::<String, Option<String>>::new());
        cache.get_or_probe(&"Ubuntu".to_string(), || Some("/usr/bin".to_string()));
        let started = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let slow = {
            let (cache, started, release) = (cache.clone(), started.clone(), release.clone());
            std::thread::spawn(move || {
                cache.get_or_probe(&"docker-desktop".to_string(), || {
                    started.wait();
                    release.wait();
                    None
                })
            })
        };
        started.wait();
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let cache = cache.clone();
            std::thread::spawn(move || {
                let _ = tx.send(cache.get_or_probe(&"Ubuntu".to_string(), || None));
            });
        }
        let hit = rx.recv_timeout(Duration::from_millis(500));
        release.wait();
        slow.join().unwrap();
        assert_eq!(
            hit.expect("a kept answer returns while another backend probes")
                .as_deref(),
            Some("/usr/bin")
        );
    }

    #[test]
    fn another_backends_probe_runs_beside_a_slow_one() {
        let cache = Arc::new(Probed::<String, Option<String>>::new());
        let started = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let slow = {
            let (cache, started, release) = (cache.clone(), started.clone(), release.clone());
            std::thread::spawn(move || {
                cache.get_or_probe(&"docker-desktop".to_string(), || {
                    started.wait();
                    release.wait();
                    None
                })
            })
        };
        started.wait();
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let cache = cache.clone();
            std::thread::spawn(move || {
                let _ = tx.send(
                    cache.get_or_probe(&"Ubuntu".to_string(), || Some("/usr/bin".to_string())),
                );
            });
        }
        let other = rx.recv_timeout(Duration::from_millis(500));
        release.wait();
        slow.join().unwrap();
        assert_eq!(
            other
                .expect("another backend probes without waiting")
                .as_deref(),
            Some("/usr/bin")
        );
    }

    #[test]
    fn forgetting_one_backend_keeps_the_others() {
        let cache = Probed::<String, Option<String>>::new();
        cache.get_or_probe(&"Ubuntu".to_string(), || Some("/a".to_string()));
        cache.get_or_probe(&"Debian".to_string(), || Some("/b".to_string()));
        cache.forget_one(&"Ubuntu".to_string());
        assert_eq!(
            cache
                .get_or_probe(&"Ubuntu".to_string(), || Some("/new".to_string()))
                .as_deref(),
            Some("/new"),
            "the forgotten backend is asked again"
        );
        assert_eq!(
            cache
                .get_or_probe(&"Debian".to_string(), || None)
                .as_deref(),
            Some("/b"),
            "the others keep their answer"
        );
    }

    #[test]
    fn a_same_key_waiter_after_forget_probes_again_and_keeps_the_fresh_answer() {
        let cache = Arc::new(Probed::<String, Option<String>>::new());
        let probes = Arc::new(AtomicUsize::new(0));
        let (started, release) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let key = "Ubuntu".to_string();
        let first = {
            let (cache, started, release, probes, key) = (
                cache.clone(),
                started.clone(),
                release.clone(),
                probes.clone(),
                key.clone(),
            );
            std::thread::spawn(move || {
                cache.get_or_probe(&key, || {
                    probes.fetch_add(1, Ordering::SeqCst);
                    started.wait();
                    release.wait();
                    Some("stale".to_string())
                })
            })
        };
        started.wait();
        let waiter = {
            let (cache, probes, key) = (cache.clone(), probes.clone(), key.clone());
            std::thread::spawn(move || {
                cache.get_or_probe(&key, || {
                    probes.fetch_add(1, Ordering::SeqCst);
                    Some("fresh".to_string())
                })
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        cache.forget();
        release.wait();
        assert_eq!(first.join().unwrap().as_deref(), Some("stale"));
        assert_eq!(waiter.join().unwrap().as_deref(), Some("fresh"));
        assert_eq!(probes.load(Ordering::SeqCst), 2);
        assert_eq!(
            cache
                .get_or_probe(&key, || Some("third".to_string()))
                .as_deref(),
            Some("fresh")
        );
    }

    #[test]
    fn many_callers_of_one_key_share_one_probe() {
        let cache = Arc::new(Probed::<String, u32>::new());
        let probes = Arc::new(AtomicUsize::new(0));
        let callers: Vec<_> = (0..16)
            .map(|_| {
                let (cache, probes) = (cache.clone(), probes.clone());
                std::thread::spawn(move || {
                    cache.get_or_probe(&"K".to_string(), || {
                        probes.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(50));
                        7
                    })
                })
            })
            .collect();
        for caller in callers {
            assert_eq!(caller.join().unwrap(), 7);
        }
        assert_eq!(probes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn concurrent_callers_share_one_probe() {
        let cache = Arc::new(Probed::<String, Option<String>>::new());
        let probes = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(2));
        let callers: Vec<_> = (0..2)
            .map(|_| {
                let (cache, probes, start) = (cache.clone(), probes.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    cache.get_or_probe(&"wsl".to_string(), || {
                        probes.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(150));
                        Some("/usr/bin".to_string())
                    })
                })
            })
            .collect();
        for caller in callers {
            assert_eq!(caller.join().unwrap().as_deref(), Some("/usr/bin"));
        }
        assert_eq!(probes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_probe_in_flight_when_forgotten_is_not_kept() {
        let cache = Arc::new(Probed::<String, Option<String>>::new());
        let started = Arc::new(Barrier::new(2));
        let forgotten = Arc::new(Barrier::new(2));
        let probe = {
            let (cache, started, forgotten) = (cache.clone(), started.clone(), forgotten.clone());
            std::thread::spawn(move || {
                cache.get_or_probe(&"wsl".to_string(), || {
                    started.wait();
                    forgotten.wait();
                    Some("stale".to_string())
                })
            })
        };
        started.wait();
        cache.forget();
        forgotten.wait();
        assert_eq!(probe.join().unwrap().as_deref(), Some("stale"));
        let fresh = cache.get_or_probe(&"wsl".to_string(), || Some("fresh".to_string()));
        assert_eq!(fresh.as_deref(), Some("fresh"));
    }

    /// Another machine's folder joins with `/` on every computer (a Windows
    /// app following a Linux machine asked for `/home/user/demo\README.md`);
    /// this computer's joins as its paths do.
    #[test]
    fn another_machines_folder_joins_with_slashes() {
        let (machine, _) = crate::features::git::tests::played_machine(false);
        let there = Folder::on(machine, "/home/user/demo");
        assert_eq!(
            there.join("README.md").to_string_lossy(),
            "/home/user/demo/README.md"
        );
        assert_eq!(
            there
                .at("/home/user/demo/docs")
                .join("guide.md")
                .to_string_lossy(),
            "/home/user/demo/docs/guide.md"
        );
        let here = std::env::temp_dir();
        assert_eq!(Folder::here(&here).join("a.txt"), here.join("a.txt"));
    }
}
