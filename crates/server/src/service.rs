//! Running the server: in the background on demand (`start`, which `stdio`
//! uses too), stopping it, asking how it is, and starting it with the
//! machine or the session (`install`):
//!
//! - Linux: a systemd user service, at boot and, with linger, while the
//!   account is logged out.
//! - macOS: a launchd agent in `~/Library/LaunchAgents`, at login, kept
//!   alive.
//! - Windows: `gentle-shell-server start` in the account's `Run` key, at
//!   sign-in. No administrator is needed for any of them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::{Connection, plain, relay};
use serde_json::json;

use crate::bridge;
use crate::host::Options;
use crate::local;
use crate::paths::{self, Paths};

/// The systemd user unit (Linux).
const UNIT: &str = "gentle-shell-server.service";
/// The launchd agent's label (macOS).
const LABEL: &str = "dev.gentle-shell.server";
/// The `Run` value (Windows).
const RUN_VALUE: &str = "Gentle Shell Server";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// How long the server may take to answer a client here.
const ANSWER_DEADLINE: Duration = Duration::from_secs(10);

/// How long `stop` waits for the server to shut down its sessions and release
/// `<state>/server.lock`.
const STOP_DEADLINE: Duration = Duration::from_secs(20);

/// What an SSH session sets to say "you are inside me". The server outlives
/// whatever started it, which is often `stdio` run over SSH by another
/// machine's Desktop, so it never keeps them: its sessions, local ones
/// included, and the tools they run would otherwise all believe they run
/// over SSH (the Antigravity CLI, say, then leaves the OS keyring).
const SSH_SESSION_ENV: [&str; 4] = [
    "SSH_CLIENT",
    "SSH_CONNECTION",
    "SSH_TTY",
    "SSH_ORIGINAL_COMMAND",
];

enum ExistingServer {
    Alive,
    Gone,
}

fn wait_for_existing(paths: &Paths, until: Instant) -> Result<ExistingServer> {
    let mut last_error = None;
    while let Some(remaining) = until
        .checked_duration_since(Instant::now())
        .filter(|dur| !dur.is_zero())
    {
        match local::probe_hello(paths, remaining.min(local::PROBE_DEADLINE)) {
            Ok(()) => return Ok(ExistingServer::Alive),
            Err(err) => last_error = Some(err),
        }
        if !local::is_locked(paths) && !local::is_reachable(paths) {
            return Ok(ExistingServer::Gone);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let message = format!(
        "the server did not start listening at {}; see {}",
        paths.endpoint.display(),
        paths.log.display()
    );
    match last_error {
        Some(error) => Err(error).context(message),
        None => bail!(message),
    }
}

/// Start a server with `options` in the background unless one answers at
/// the endpoint (whatever its options). `true` when this started one; it
/// listens once this returns.
pub fn start(paths: &Paths, options: &Options) -> Result<bool> {
    paths.create()?;
    if local::is_locked(paths) || local::is_reachable(paths) {
        let until = Instant::now() + ANSWER_DEADLINE;
        if matches!(wait_for_existing(paths, until)?, ExistingServer::Alive) {
            return Ok(false);
        }
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)
        .with_context(|| format!("could not open {}", paths.log.display()))?;
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command
        .arg("run")
        .args(options.args())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    for name in SSH_SESSION_ENV {
        command.env_remove(name);
    }
    let mut child = spawn_detached(&mut command).context("could not start the server")?;
    let until = Instant::now() + ANSWER_DEADLINE;
    let mut last_error = None;
    while let Some(remaining) = until
        .checked_duration_since(Instant::now())
        .filter(|dur| !dur.is_zero())
    {
        match local::probe_hello(paths, remaining.min(local::PROBE_DEADLINE)) {
            Ok(()) => {
                if child.try_wait()?.is_some() {
                    return Ok(false);
                }
                return Ok(local::lock_owner_pid(paths) == Some(child.id()));
            }
            Err(err) => last_error = Some(err),
        }
        if let Some(status) = child.try_wait()? {
            // Another concurrent `start` may have won the single-instance lock
            // just before our child ran; wait for that winner to finish boot.
            if (local::is_locked(paths) || local::is_reachable(paths))
                && matches!(wait_for_existing(paths, until)?, ExistingServer::Alive)
            {
                return Ok(false);
            }
            bail!(
                "the server stopped at once ({status}); see {}",
                paths.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let message = format!(
        "the server did not start listening at {}; see {}",
        paths.endpoint.display(),
        paths.log.display()
    );
    match last_error {
        Some(error) => Err(error).context(message),
        None => bail!(message),
    }
}

/// Start `command` so that it outlives what started it: an SSH session or a
/// terminal ending doesn't take it along.
fn spawn_detached(command: &mut Command) -> std::io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        command.spawn()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // Out of the job OpenSSH (or a terminal) closes with the session,
        // when the job allows it; otherwise as before.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        keep_std_handles_here();
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        command.spawn().or_else(|_| {
            command.creation_flags(flags);
            command.spawn()
        })
    }
}

/// Keep this process's stdin, stdout and stderr out of the server it starts.
/// `Command` starts a child with `bInheritHandles`, so Windows gives it every
/// inheritable handle of this process, not only the three it is handed, and
/// ours are inheritable: an SSH session's channel (`stdio`), or the pipes of
/// whoever reads this command's output (`start`). The server would hold them
/// open as long as it runs, and that reader would never see them end. This
/// process goes on using them. A handle that fails to change (none, with no
/// console) has no reader to keep waiting.
#[cfg(windows)]
fn keep_std_handles_here() {
    use std::os::windows::io::AsRawHandle as _;
    use std::os::windows::raw::HANDLE;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: HANDLE, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: the call only clears the inheritance flag of a handle; one
        // that isn't open (null, or none) makes it fail and changes nothing.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StopOutcome {
    Stopped,
    NotRunning,
}

/// Ask the server to stop its sessions and exit, and wait until it has.
pub fn stop(paths: &Paths) -> Result<()> {
    match stop_within(paths, ANSWER_DEADLINE, STOP_DEADLINE)? {
        StopOutcome::Stopped => println!("stopped"),
        StopOutcome::NotRunning => println!("not running"),
    }
    Ok(())
}

fn stop_within(
    paths: &Paths,
    connect_deadline: Duration,
    stop_deadline: Duration,
) -> Result<StopOutcome> {
    let until = Instant::now() + stop_deadline;
    let connection = match connect_within(paths, connect_deadline.min(stop_deadline)) {
        Ok(connection) => connection,
        Err(_) => {
            if !local::is_locked(paths) {
                return Ok(StopOutcome::NotRunning);
            }
            let Some(connection) = wait_for_locked_server(paths, until, stop_deadline)? else {
                return Ok(StopOutcome::Stopped);
            };
            connection
        }
    };
    connection.send(&json!({"type": "stop_server"}))?;
    wait_for_stop(paths, stop_deadline)?;
    Ok(StopOutcome::Stopped)
}

fn wait_for_locked_server(
    paths: &Paths,
    until: Instant,
    deadline: Duration,
) -> Result<Option<Connection>> {
    while let Some(remaining) = until
        .checked_duration_since(Instant::now())
        .filter(|dur| !dur.is_zero())
    {
        if !local::is_locked(paths) && !local::is_reachable(paths) {
            return Ok(None);
        }
        if let Ok(connection) = connect_within(paths, remaining.min(local::PROBE_DEADLINE)) {
            return Ok(Some(connection));
        }
        if !local::is_locked(paths) && !local::is_reachable(paths) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !local::is_locked(paths) && !local::is_reachable(paths) {
        return Ok(None);
    }
    bail!("the server did not stop within {deadline:?}")
}

fn wait_for_stop(paths: &Paths, deadline: Duration) -> Result<()> {
    let until = Instant::now() + deadline;
    while local::is_locked(paths) || local::is_reachable(paths) {
        if Instant::now() >= until {
            bail!("the server did not stop within {deadline:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

pub fn status(paths: &Paths) -> Result<()> {
    let connection = match connect(paths) {
        Ok(connection) => connection,
        Err(error) => {
            println!("not running ({error:#})");
            return Ok(());
        }
    };
    connection.send(&json!({"type": "list"}))?;
    let list = plain::first_message(&connection, ANSWER_DEADLINE)
        .ok_or_else(|| anyhow!("the server did not list its sessions"))?;
    let sessions = list["sessions"].as_array().cloned().unwrap_or_default();
    println!(
        "running; endpoint {}; {} session(s)",
        paths.endpoint.display(),
        sessions.len()
    );
    for session in sessions {
        println!(
            "  {}  {}  {}",
            session["id"].as_str().unwrap_or_default(),
            session["title"].as_str().unwrap_or_default(),
            session["cwd"].as_str().unwrap_or_default()
        );
    }
    // Whether it serves the phone, never where: the prefix is secret, and
    // this output ends up pasted in bug reports. `phone-url` says where.
    if let Ok(web) = web_status(&connection) {
        match (web.on, web.error) {
            (false, _) => {}
            (true, Some(error)) => println!("phone access: not serving ({error})"),
            (true, None) => println!(
                "phone access: serving; `gentle-shell-server phone-url` says how to reach it"
            ),
        }
    }
    Ok(())
}

/// `phone-url`: how the phone reaches this machine (the `tailscale serve`
/// command with the secret prefix, then the address to open on it), or why
/// it can't. It fails when no server answers, and never starts one.
pub fn phone_url(paths: &Paths) -> Result<()> {
    let connection = connect(paths).map_err(|error| {
        anyhow!(
            "no server runs here ({error:#}); `gentle-shell-server start --web` starts one \
             serving the phone"
        )
    })?;
    let web = web_status(&connection)?;
    if !web.on {
        bail!(
            "phone access is off; start the server with --web, or switch it on in Gentle Shell \
             Desktop under Configuration > Remote access > Tailnet > Phone access"
        );
    }
    if let Some(error) = web.error {
        bail!("phone access is not serving: {error}");
    }
    // `tailscale serve --bg` serves HTTPS on this machine's MagicDNS name.
    let open = crate::tailnet::Tailscale::find()
        .and_then(|tailscale| tailscale.status())
        .ok()
        .and_then(|status| status.name)
        .map_or_else(
            || "this machine's tailnet address (https://<machine>.<tailnet>.ts.net/)".to_string(),
            |name| format!("https://{name}/"),
        );
    println!(
        "Run this once on this machine:\n  tailscale serve --bg http://127.0.0.1:{}/{}",
        web.port, web.prefix
    );
    println!(
        "Then open {open} on your phone, on the same tailnet, signed in to Tailscale as this \
         machine's owner."
    );
    Ok(())
}

/// How the server says phone access stands.
fn web_status(connection: &Connection) -> Result<relay::WebStatus> {
    connection.send(&relay::web(None))?;
    loop {
        let message = plain::first_message(connection, ANSWER_DEADLINE)
            .ok_or_else(|| anyhow!("the server did not say how phone access stands"))?;
        if message["type"] == "hosting" {
            return relay::WebStatus::parse(&message)
                .ok_or_else(|| anyhow!("the server did not say how phone access stands"));
        }
    }
}

/// `list`: this machine's sessions (id, state, title, folder), as a table
/// or, with `json`, a JSON array. It fails when no server answers, and
/// never starts one. Sessions closed with undo are out of it, as out of
/// every list a person sees.
pub fn list(paths: &Paths, json: bool) -> Result<()> {
    let connection = connect(paths).map_err(|error| {
        anyhow!("no server runs here ({error:#}); `gentle-shell-server start` starts one")
    })?;
    connection.send(&json!({"type": "list"}))?;
    let listed = loop {
        let message = plain::first_message(&connection, ANSWER_DEADLINE)
            .ok_or_else(|| anyhow!("the server did not list its sessions"))?;
        if message["type"] == "sessions" {
            break message;
        }
    };
    let sessions: Vec<relay::SessionInfo> = relay::parse_sessions(&listed)
        .into_iter()
        .filter(|session| !session.closed)
        .collect();
    let state = |session: &relay::SessionInfo| session.activity.map_or("", |a| a.as_str());
    if json {
        let entries: Vec<serde_json::Value> = sessions
            .iter()
            .map(|session| {
                json!({"id": session.id, "state": session.activity.map(|a| a.as_str()),
                    "title": session.title, "cwd": session.cwd})
            })
            .collect();
        println!("{}", serde_json::Value::Array(entries));
        return Ok(());
    }
    if sessions.is_empty() {
        println!("no sessions");
        return Ok(());
    }
    let width = |header: &str, column: &dyn Fn(&relay::SessionInfo) -> usize| {
        sessions
            .iter()
            .map(column)
            .chain([header.len()])
            .max()
            .unwrap_or(0)
    };
    let id = width("ID", &|s| s.id.chars().count());
    let states = width("STATE", &|s| state(s).len());
    let title = width("TITLE", &|s| s.title.chars().count());
    println!("{:id$}  {:states$}  {:title$}  CWD", "ID", "STATE", "TITLE");
    for session in &sessions {
        println!(
            "{:id$}  {:states$}  {:title$}  {}",
            session.id,
            state(session),
            session.title,
            session.cwd.as_deref().unwrap_or_default()
        );
    }
    Ok(())
}

/// A client connection to the running server, past `hello`.
fn connect(paths: &Paths) -> Result<Connection> {
    connect_within(paths, ANSWER_DEADLINE)
}

fn connect_within(paths: &Paths, deadline: Duration) -> Result<Connection> {
    let until = Instant::now() + deadline;
    let socket = local::connect_with_timeout(paths, deadline)?;
    let remaining = until
        .checked_duration_since(Instant::now())
        .filter(|dur| !dur.is_zero())
        .ok_or_else(|| anyhow!("the server did not answer"))?;
    join_within(socket, remaining)
}

/// A client connection over `socket`, the server's endpoint, past `hello`.
pub fn join(socket: local::LocalStream) -> Result<Connection> {
    join_within(socket, ANSWER_DEADLINE)
}

fn join_within(socket: local::LocalStream, deadline: Duration) -> Result<Connection> {
    let connection = Connection::plain(local::relay_stream(socket), "local".into())?;
    plain::greet(&connection, deadline)?.ok_or_else(|| anyhow!("the server did not answer"))?;
    Ok(connection)
}

/// Start the server with `options` with the machine or the session, and
/// now; return once it listens. One started by hand is stopped first: it
/// would keep the endpoint.
pub fn install(paths: &Paths, options: &Options) -> Result<()> {
    let exe = dunce_exe()?;
    if local::is_reachable(paths) || local::is_locked(paths) {
        stop(paths)?;
    }
    paths.create()?;
    if cfg!(target_os = "linux") {
        install_systemd(paths, &exe, options)?;
    } else if cfg!(target_os = "macos") {
        install_launchd(paths, &exe, options)?;
    } else if cfg!(windows) {
        install_run_key(paths, &exe, options)?;
    } else {
        bail!(
            "install knows systemd, launchd and Windows. Here, have your service manager \
             run `{} run`",
            exe.display()
        );
    }
    // The service manager returns once it started the process, before it
    // listens: `status` right after would say it isn't running.
    bridge::wait_for(paths, ANSWER_DEADLINE)?;
    println!("listening at {}", paths.endpoint.display());
    Ok(())
}

pub fn uninstall(paths: &Paths) -> Result<()> {
    let removed = if cfg!(target_os = "linux") {
        uninstall_systemd()?
    } else if cfg!(target_os = "macos") {
        uninstall_launchd()?
    } else if cfg!(windows) {
        uninstall_run_key()
    } else {
        None
    };
    match removed {
        Some(what) => println!("removed {what}"),
        None => println!("no service installed"),
    }
    if local::is_reachable(paths) || local::is_locked(paths) {
        stop(paths)?;
    }
    Ok(())
}

/// This program, as the service should run it.
fn dunce_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(std::fs::canonicalize(&exe)
        .map(|path| strip_verbatim(&path))
        .unwrap_or(exe))
}

/// `\\?\C:\…` (what Windows' canonicalize gives) as `C:\…`, which the
/// `Run` key and `cmd` take.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

fn install_systemd(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    systemctl(&["--version"]).context("systemd's systemctl is not available")?;
    let dir = config_dir()?.join("systemd/user");
    std::fs::create_dir_all(&dir)?;
    let unit = dir.join(UNIT);
    // Folders that exist now; `unit_path` keeps the ones a unit can carry.
    let path = unit_path(std::env::split_paths(&pi_rpc::child_path()).filter(|dir| dir.is_dir()));
    std::fs::write(
        &unit,
        unit_text(exe, &options.args(), &paths.log, path.as_deref()),
    )
    .with_context(|| format!("could not write {}", unit.display()))?;
    systemctl(&["daemon-reload"])?;
    // `enable --now` leaves a running server as it was: restart it, so a new
    // binary or new options apply, as launchd's bootout and bootstrap do.
    systemctl(&["enable", UNIT])?;
    systemctl(&["restart", UNIT])?;
    println!(
        "installed {}; the server runs now and at boot",
        unit.display()
    );
    let linger = Command::new("loginctl")
        .arg("enable-linger")
        .status()
        .is_ok_and(|status| status.success());
    if !linger {
        println!(
            "To keep it running while you are logged out, run: sudo loginctl enable-linger {}",
            std::env::var("USER").unwrap_or_else(|_| "$USER".into())
        );
    }
    Ok(())
}

fn uninstall_systemd() -> Result<Option<String>> {
    let unit = config_dir()?.join("systemd/user").join(UNIT);
    if !unit.exists() {
        return Ok(None);
    }
    // Already stopped or never enabled is fine.
    let _ = systemctl(&["disable", "--now", UNIT]);
    std::fs::remove_file(&unit)?;
    let _ = systemctl(&["daemon-reload"]);
    Ok(Some(unit.display().to_string()))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let mut all = vec!["--user"];
    all.extend_from_slice(args);
    run("systemctl", &all)
}

fn config_dir() -> Result<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| paths::home().map(|home| home.join(".config")))
        .ok_or_else(|| anyhow!("no home folder"))
}

/// The unit that runs `exe` as the server with `args`, its output in `log`
/// (as `start` and launchd write it; the journal has systemd's own lines).
/// `path` ([`unit_path`]) is the PATH the server's sessions search: a user
/// unit starts without the login shell's, so the folders `install` found
/// `gentle-shell` (a pnpm global install) and its Node in are written with
/// the unit. systemd ends the sessions' agents with it (they are in its
/// cgroup). A server that can't listen yet (Tailscale still connecting at
/// boot) exits and is tried again every 5 seconds.
fn unit_text(exe: &Path, args: &[String], log: &Path, path: Option<&str>) -> String {
    let mut command = format!("\"{}\" run", exe.display());
    for arg in args {
        command.push(' ');
        command.push_str(arg);
    }
    let environment =
        path.map_or_else(String::new, |path| format!("Environment=\"PATH={path}\"\n"));
    let log = log.display();
    format!(
        "[Unit]\n\
         Description=Gentle Shell server (agent sessions for Gentle Shell Desktop)\n\
         \n\
         [Service]\n\
         {environment}\
         ExecStart={command}\n\
         StandardOutput=append:{log}\n\
         StandardError=append:{log}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// `dirs` as the value of the unit's quoted `Environment="PATH=…"`, in order,
/// or `None` when none is left. Only absolute folders are kept: the server
/// starts sessions in folders its clients pick, where an empty entry, `.` or
/// `node_modules/.bin` would find `node` inside the opened project. So are
/// dropped the ones systemd can't hold as written: not UTF-8, or with a
/// control character (a newline would start a directive of its own).
/// `\` and `"` are escaped, and `%` (systemd's specifiers) doubled.
fn unit_path(dirs: impl IntoIterator<Item = PathBuf>) -> Option<String> {
    let mut value = String::new();
    for dir in dirs {
        let Some(text) = dir.to_str() else {
            continue;
        };
        if !text.starts_with('/') || text.chars().any(char::is_control) {
            continue;
        }
        if !value.is_empty() {
            value.push(':');
        }
        for c in text.chars() {
            match c {
                '\\' | '"' => {
                    value.push('\\');
                    value.push(c);
                }
                '%' => value.push_str("%%"),
                c => value.push(c),
            }
        }
    }
    (!value.is_empty()).then_some(value)
}

fn launch_agent() -> Result<PathBuf> {
    let home = paths::home().ok_or_else(|| anyhow!("no home folder"))?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

/// `gui/<uid>`, the launchd domain of this account's login session.
fn launchd_domain() -> Result<String> {
    let output = Command::new("id").arg("-u").output()?;
    let uid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if uid.is_empty() {
        bail!("could not read this account's user id");
    }
    Ok(format!("gui/{uid}"))
}

fn install_launchd(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    let plist = launch_agent()?;
    if let Some(dir) = plist.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut args = vec![exe.display().to_string(), "run".into()];
    args.extend(options.args());
    std::fs::write(&plist, plist_text(&args, &paths.log))
        .with_context(|| format!("could not write {}", plist.display()))?;
    let domain = launchd_domain()?;
    // A previous install is replaced.
    let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
    run(
        "launchctl",
        &["bootstrap", &domain, &plist.to_string_lossy()],
    )?;
    println!(
        "installed {}; the server runs now and at login",
        plist.display()
    );
    Ok(())
}

fn uninstall_launchd() -> Result<Option<String>> {
    let plist = launch_agent()?;
    if !plist.exists() {
        return Ok(None);
    }
    let domain = launchd_domain()?;
    let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
    std::fs::remove_file(&plist)?;
    Ok(Some(plist.display().to_string()))
}

/// The launchd agent running `args`, restarted when it fails, its output
/// in `log`.
fn plist_text(args: &[String], log: &Path) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let args: String = args
        .iter()
        .map(|arg| format!("    <string>{}</string>\n", escape(arg)))
        .collect();
    let log = escape(&log.display().to_string());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20 <key>Label</key>\n\
         \x20 <string>{LABEL}</string>\n\
         \x20 <key>ProgramArguments</key>\n\
         \x20 <array>\n\
         {args}\
         \x20 </array>\n\
         \x20 <key>RunAtLoad</key>\n\
         \x20 <true/>\n\
         \x20 <key>KeepAlive</key>\n\
         \x20 <dict>\n\
         \x20   <key>SuccessfulExit</key>\n\
         \x20   <false/>\n\
         \x20 </dict>\n\
         \x20 <key>ThrottleInterval</key>\n\
         \x20 <integer>5</integer>\n\
         \x20 <key>StandardOutPath</key>\n\
         \x20 <string>{log}</string>\n\
         \x20 <key>StandardErrorPath</key>\n\
         \x20 <string>{log}</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

fn install_run_key(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    let line = run_line(exe, &options.args());
    run(
        "reg",
        &[
            "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &line, "/f",
        ],
    )?;
    // A running server keeps its old binary and options: replace it, as
    // systemd's restart and launchd's bootout and bootstrap do.
    stop(paths)?;
    start(paths, options)?;
    println!("installed; the server runs now and when you sign in to Windows");
    Ok(())
}

fn uninstall_run_key() -> Option<String> {
    run("reg", &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
        .ok()
        .map(|()| format!(r"{RUN_KEY}\{RUN_VALUE}"))
}

/// The `Run` value: `start`, which detaches the server and exits.
fn run_line(exe: &Path, args: &[String]) -> String {
    let mut line = format!("\"{}\" start", exe.display());
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// Run `program` with `args`; its stderr is the error when it fails.
fn run(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {program}"))?;
    if output.status.success() {
        Ok(())
    } else {
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            tailnet: Some(47471),
            allow_identified: true,
            ..Options::default()
        }
    }

    #[test]
    fn the_unit_runs_the_installed_binary_with_its_options_logs_and_restarts_it() {
        let exe = Path::new("/home/me/.local/bin/gentle-shell-server");
        let log = Path::new("/home/me/.local/state/gentle-shell-server/server.log");
        let text = unit_text(exe, &[], log, Some("/usr/bin:/bin"));
        assert!(text.contains("ExecStart=\"/home/me/.local/bin/gentle-shell-server\" run\n"));
        assert!(text.contains(
            "StandardOutput=append:/home/me/.local/state/gentle-shell-server/server.log\n"
        ));
        assert!(text.contains("StandardError=append:"));
        assert!(text.contains("Restart=on-failure"));
        assert!(text.contains("WantedBy=default.target"));
        assert!(
            unit_text(exe, &options().args(), log, Some("/usr/bin:/bin"))
                .contains("run --tailnet=47471 --tailnet-allow-identified\n")
        );
    }

    #[test]
    fn the_unit_carries_the_path_the_install_read_so_it_finds_the_launcher() {
        let exe = Path::new("/home/me/.local/bin/gentle-shell-server");
        let log = Path::new("/home/me/.local/state/gentle-shell-server/server.log");
        // A user unit gets none of the login shell's PATH: a pnpm global
        // install's folder is not in the default one, so the server could not
        // find `gentle-shell`. `install` writes the PATH it read with the unit.
        let path = unit_path(["/home/me/.local/share/pnpm", "/usr/bin"].map(PathBuf::from));
        assert!(
            unit_text(exe, &[], log, path.as_deref())
                .contains("Environment=\"PATH=/home/me/.local/share/pnpm:/usr/bin\"\n")
        );
        // Nothing a unit can carry: no line, systemd's default PATH.
        assert!(!unit_text(exe, &[], log, None).contains("Environment="));
    }

    #[test]
    fn the_unit_path_keeps_only_absolute_folders_systemd_reads_as_written() {
        let path = |dirs: &[&str]| unit_path(dirs.iter().map(PathBuf::from));
        // A home folder with a space stays one value.
        assert_eq!(
            path(&["/home/Ana Li/bin", "/usr/bin"]).as_deref(),
            Some("/home/Ana Li/bin:/usr/bin")
        );
        // Sessions run in the folder a client opened: an entry relative to
        // it would find `node` in that project.
        assert_eq!(
            path(&["", ".", "node_modules/.bin", "/usr/bin"]).as_deref(),
            Some("/usr/bin")
        );
        // A newline would start a directive; the entry is dropped.
        assert_eq!(
            path(&["/x\nExecStartPre=/bin/sh", "/usr/bin"]).as_deref(),
            Some("/usr/bin")
        );
        // `%` is a specifier and `\` and `"` escapes inside the quotes.
        assert_eq!(
            path(&["/opt/100%", r"/opt/a\b", "/opt/\"q\""]).as_deref(),
            Some(r#"/opt/100%%:/opt/a\\b:/opt/\"q\""#)
        );
        assert_eq!(path(&["relative", ""]), None);
    }

    #[test]
    fn the_launch_agent_runs_the_server_with_its_options_and_logs() {
        let args = [
            "/Users/me/.local/bin/gentle-shell-server".to_string(),
            "run".into(),
        ]
        .into_iter()
        .chain(options().args())
        .collect::<Vec<_>>();
        let text = plist_text(&args, Path::new("/Users/me/Library/A & B/server.log"));
        assert!(text.contains("<string>dev.gentle-shell.server</string>"));
        assert!(text.contains("<string>--tailnet=47471</string>"));
        assert!(text.contains("<string>/Users/me/Library/A &amp; B/server.log</string>"));
        assert!(text.contains("<key>SuccessfulExit</key>"));
    }

    #[test]
    fn the_run_key_starts_the_server_detached() {
        let exe = Path::new(
            r"C:\Users\Ana Li\AppData\Local\Programs\gentle-shell-server\gentle-shell-server.exe",
        );
        assert_eq!(
            run_line(exe, &["--tailnet=47471".into()]),
            r#""C:\Users\Ana Li\AppData\Local\Programs\gentle-shell-server\gentle-shell-server.exe" start --tailnet=47471"#
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\C:\Tools\gss.exe")),
            PathBuf::from(r"C:\Tools\gss.exe")
        );
    }

    fn bind_raw_endpoint(paths: &Paths) -> Box<dyn std::any::Any + Send> {
        let _ = std::fs::remove_file(&paths.endpoint);
        #[cfg(unix)]
        {
            Box::new(std::os::unix::net::UnixListener::bind(&paths.endpoint).unwrap())
        }
        #[cfg(not(unix))]
        {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let record = json!({
                "port": listener.local_addr().unwrap().port(),
                "token": local::token().unwrap(),
            });
            std::fs::write(&paths.endpoint, record.to_string()).unwrap();
            Box::new(listener)
        }
    }

    #[test]
    fn wait_for_existing_rejects_hung_reachable_listener_without_hello() {
        let dir = std::env::temp_dir().join(format!("gss-svc-hang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        let _listener = bind_raw_endpoint(&paths);
        assert!(local::is_reachable(&paths));
        let err = wait_for_existing(&paths, Instant::now() + Duration::from_millis(120))
            .err()
            .expect("a reachable listener that never answers hello must fail");
        assert!(
            format!("{err:#}").contains("did not start listening"),
            "unexpected error: {err:#}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_for_stop_waits_for_both_lock_release_and_endpoint_close() {
        let dir = std::env::temp_dir().join(format!("gss-svc-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        // Legacy server (no lock): must wait until the endpoint closes even
        // when it no longer answers `hello`.
        let legacy_listener = bind_raw_endpoint(&paths);
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            drop(legacy_listener);
        });
        let started = Instant::now();
        wait_for_stop(&paths, Duration::from_secs(2)).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(100),
            "legacy stop returned before endpoint closed: {:?}",
            started.elapsed()
        );
        closer.join().unwrap();

        // Locked server: must wait until `server.lock` is released.
        let lock = local::InstanceLock::acquire(&paths).unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            drop(lock);
        });
        let started = Instant::now();
        wait_for_stop(&paths, Duration::from_secs(2)).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(100),
            "locked stop returned before lock released: {:?}",
            started.elapsed()
        );
        releaser.join().unwrap();

        // Transient lock released before a legacy endpoint closes: must keep
        // waiting until the endpoint closes as well.
        let transient_lock = local::InstanceLock::acquire(&paths).unwrap();
        let slow_listener = bind_raw_endpoint(&paths);
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            drop(transient_lock);
            std::thread::sleep(Duration::from_millis(120));
            drop(slow_listener);
        });
        let started = Instant::now();
        wait_for_stop(&paths, Duration::from_secs(2)).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(140),
            "stop returned prematurely after transient lock release while endpoint remained open: {:?}",
            started.elapsed()
        );
        stopper.join().unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_within_handles_absent_stopping_stuck_and_starting_locked_servers() {
        use std::io::{BufRead as _, BufReader, Write as _};

        let dir = std::env::temp_dir().join(format!("gss-svc-stop-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();

        // 1. No server running: preserves existing NotRunning success behavior.
        assert_eq!(
            stop_within(
                &paths,
                Duration::from_millis(100),
                Duration::from_millis(200)
            )
            .unwrap(),
            StopOutcome::NotRunning
        );

        // 2. Server already shutting down (endpoint gone, lock still held):
        // waits until lock releases and reports Stopped.
        let lock = local::InstanceLock::acquire(&paths).unwrap();
        let started = Instant::now();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            drop(lock);
        });
        assert_eq!(
            stop_within(&paths, Duration::from_millis(100), Duration::from_secs(2)).unwrap(),
            StopOutcome::Stopped
        );
        assert!(started.elapsed() >= Duration::from_millis(100));
        releaser.join().unwrap();

        // 3. Server holds lock past deadline without becoming ready or exiting:
        // returns an error so callers like `install` do not proceed.
        let stuck_lock = local::InstanceLock::acquire(&paths).unwrap();
        let err = stop_within(
            &paths,
            Duration::from_millis(50),
            Duration::from_millis(150),
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("did not stop within"),
            "unexpected error: {err:#}"
        );
        drop(stuck_lock);

        // 4. Server holds lock before binding, then binds and answers `hello`:
        // waits for readiness, sends `stop_server`, and waits until shutdown completes.
        let starting_lock = local::InstanceLock::acquire(&paths).unwrap();
        let server_paths = paths.clone();
        let server = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            let listener =
                local::Listener::bind_with_lock(&server_paths, std::sync::Arc::new(starting_lock))
                    .unwrap();
            let has_token = listener.token().is_some();
            let mut stream = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            if has_token {
                let _ = lines.next().unwrap().unwrap();
            }
            let hello_line = lines.next().unwrap().unwrap();
            let hello_msg: serde_json::Value = serde_json::from_str(&hello_line).unwrap();
            assert_eq!(hello_msg["type"], "hello");
            writeln!(stream, "{}", plain::hello()).unwrap();
            stream.flush().unwrap();
            let stop_line = lines.next().unwrap().unwrap();
            let stop_msg: serde_json::Value = serde_json::from_str(&stop_line).unwrap();
            assert_eq!(stop_msg["type"], "stop_server");
            drop(lines);
            drop(stream);
            std::thread::sleep(Duration::from_millis(80));
            drop(listener);
        });
        assert_eq!(
            stop_within(&paths, Duration::from_millis(100), Duration::from_secs(2)).unwrap(),
            StopOutcome::Stopped
        );
        assert!(!local::is_locked(&paths));
        assert!(!local::is_reachable(&paths));
        server.join().unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
