//! Maestro: UI automation the agent drives as a tool. It taps, types, swipes,
//! asserts and takes screenshots on Android emulators, iOS simulators and web
//! pages (a managed Chromium), and runs Maestro's YAML flows. The app puts a
//! Java runtime (when there is no Java 17+) and the Maestro CLI in its own
//! toolchain folder, no sudo, then registers `maestro mcp` with Pi through
//! `gentle-shell mcp add`, so Pi writes its own `mcp.json`. Settings' UI
//! testing section drives all of it.

use std::path::{Path, PathBuf};

use serde_json::Value;

use gentle_core::backend::Backend;

use super::probe::{output_of, parse_version, run_logged};
use super::{Log, Words, fetch, refresh_paths, toolchain_dir, user_home};
use crate::features::backend;

/// Maestro runs on Java 17 or newer.
const MIN_JAVA: u64 = 17;
/// The MCP server's name, so its tools are `mcp__maestro__…`.
const SERVER: &str = "maestro";
const DESCRIPTION: &str = "UI testing on Android emulators, iOS simulators and web pages \
(Chromium): list devices, take screenshots, inspect the screen, and run Maestro commands and \
flows (launch apps, tap, type, swipe, assert).";

fn script() -> &'static str {
    if cfg!(windows) {
        "maestro.bat"
    } else {
        "maestro"
    }
}

fn java_exe() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

/// Where the app installs the CLI's launcher scripts.
pub fn toolchain_bin(toolchain: &Path) -> PathBuf {
    toolchain.join("maestro").join("bin")
}

/// The `bin` of the Java runtime the app installs.
pub fn toolchain_java_bin(toolchain: &Path) -> PathBuf {
    java_home_in(toolchain.join("java")).join("bin")
}

/// A Java runtime's home inside its unpacked folder (macOS bundles keep it
/// in `Contents/Home`).
fn java_home_in(root: PathBuf) -> PathBuf {
    let bundle = root.join("Contents").join("Home");
    if bundle.is_dir() { bundle } else { root }
}

/// The major version in a JDK/JRE `release` file (`JAVA_VERSION="21.0.5"`,
/// or `"1.8.0_402"` for Java 8).
pub fn java_release_major(text: &str) -> Option<u64> {
    let version = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("JAVA_VERSION="))?
        .trim_matches('"');
    let (major, minor, _) = parse_version(version)?;
    Some(if major == 1 { minor } else { major })
}

fn java_major(home: &Path) -> Option<u64> {
    java_release_major(&std::fs::read_to_string(home.join("release")).ok()?)
}

/// A Java 17+ home: the app's own, `JAVA_HOME`, the one macOS's
/// `java_home` picks, or the one behind the `java` on the PATH.
fn java_home() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(toolchain) = toolchain_dir() {
        candidates.push(java_home_in(toolchain.join("java")));
    }
    if let Some(home) = std::env::var_os("JAVA_HOME").filter(|h| !h.is_empty()) {
        candidates.push(PathBuf::from(home));
    }
    if cfg!(target_os = "macos")
        && let Some(home) = output_of(Path::new("/usr/libexec/java_home"), &["-v", "17+"])
    {
        candidates.push(PathBuf::from(home.trim()));
    }
    if let Some(home) = pi_rpc::find_program("java")
        .and_then(|java| java.canonicalize().ok())
        .and_then(|java| Some(java.parent()?.parent()?.to_path_buf()))
    {
        candidates.push(home);
    }
    candidates.into_iter().find(|home| {
        home.join("bin").join(java_exe()).is_file()
            && java_major(home).is_some_and(|major| major >= MIN_JAVA)
    })
}

/// The Maestro CLI: the app's own, the one on the PATH, or the official
/// installer's `~/.maestro/bin`.
fn maestro() -> Option<PathBuf> {
    app_cli()
        .or_else(|| pi_rpc::find_program("maestro"))
        .or_else(|| {
            Some(user_home().join(".maestro").join("bin").join(script())).filter(|p| p.is_file())
        })
}

/// The CLI the app installed, if any.
fn app_cli() -> Option<PathBuf> {
    toolchain_dir()
        .map(|toolchain| toolchain_bin(&toolchain).join(script()))
        .filter(|path| path.is_file())
}

/// Pi's global `mcp.json` has an enabled `maestro` server.
pub fn registered(mcp_json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(mcp_json) else {
        return false;
    };
    let server = &value["mcpServers"][SERVER];
    server.is_object() && server["enabled"] != false
}

fn is_registered(agent: &Path) -> bool {
    std::fs::read_to_string(agent.join("mcp.json")).is_ok_and(|text| registered(&text))
}

/// What Settings shows about Maestro.
#[derive(Clone, Debug, PartialEq)]
pub struct MaestroStatus {
    pub cli: Option<PathBuf>,
    /// The CLI is the app's own, so Remove can delete it.
    pub app_owned: bool,
    /// A Java 17+ home and its major version.
    pub java: Option<(PathBuf, u64)>,
    /// Pi's `mcp.json` has the `maestro` server.
    pub connected: bool,
}

/// Blocking: looks for the CLI, Java and the registration, where agents run.
pub fn status() -> MaestroStatus {
    if let Some(choice) = super::remote::backend() {
        return remote_status(&choice).unwrap_or(MaestroStatus {
            cli: None,
            app_owned: false,
            java: None,
            connected: false,
        });
    }
    let cli = maestro();
    MaestroStatus {
        app_owned: cli.is_some() && cli == app_cli(),
        cli,
        java: java_home().and_then(|home| java_major(&home).map(|major| (home, major))),
        connected: is_registered(&pi_rpc::resolve_homes().agent),
    }
}

/// `maestro: connected, 10 tools (…)` from `gentle-shell mcp list`.
pub fn server_line(list: &str) -> Option<String> {
    list.lines()
        .map(str::trim)
        .find(|line| line.starts_with(&format!("{SERVER}:")))
        .map(str::to_string)
}

/// `gentle-shell` where agents run.
fn launcher(words: &Words) -> Result<pi_rpc::LaunchSpec, String> {
    backend::home_shell_spec().map_err(|_| words.maestro_install_shell_first.clone())
}

/// Blocking: starts the server the way the agent would and reports what Pi
/// sees (`maestro: connected, 10 tools …`, or the error).
pub fn test_connection(words: &Words) -> Result<String, String> {
    let output = launcher(words)?
        .launcher_command(["mcp", "list"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{} {e}", words.maestro_shell_didnt_start))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server_line(&text).ok_or_else(|| words.maestro_no_server.clone())
}

/// `gentle-shell mcp remove maestro`: the agent loses the tools; the CLI
/// stays installed.
pub fn disconnect(log: &Log, words: &Words) -> Result<(), String> {
    log(words.maestro_disconnecting.clone());
    run_logged(
        launcher(words)?.launcher_command(["mcp", "remove", SERVER]),
        "gentle-shell mcp remove",
        log,
        words,
    )
}

/// Disconnect, then delete the CLI and the Java runtime the app installed.
/// A Maestro or Java you installed yourself is left alone.
pub fn remove(log: &Log, words: &Words) -> Result<(), String> {
    if let Some(choice) = super::remote::backend() {
        return remote_remove(&choice, log, words);
    }
    if is_registered(&pi_rpc::resolve_homes().agent) {
        disconnect(log, words)?;
    }
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    for (dir, what) in [
        (toolchain.join("maestro"), "Maestro".to_string()),
        (toolchain.join("java"), words.java_runtime.clone()),
    ] {
        if dir.exists() {
            log(format!(
                "{} {what} {} {}…",
                words.maestro_deleting_the,
                words.remote_in,
                dir.display()
            ));
            std::fs::remove_dir_all(&dir)
                .map_err(|e| format!("{} {}: {e}", words.error_delete, dir.display()))?;
        }
    }
    refresh_paths();
    Ok(())
}

/// Java (when missing), the CLI (when missing), then the MCP server.
pub fn install(log: &Log, words: &Words) -> Result<(), String> {
    if let Some(choice) = super::remote::backend() {
        return remote_install(&choice, log, words);
    }
    let spec = launcher(words)?;
    let java = match java_home() {
        Some(home) => {
            log(format!("{} {}.", words.maestro_using_java, home.display()));
            home
        }
        None => {
            fetch::install_java_runtime(log, words)?;
            java_home().ok_or_else(|| words.maestro_java_no_run.clone())?
        }
    };
    let maestro = match maestro() {
        Some(maestro) => {
            log(format!(
                "{} {}.",
                words.maestro_using_cli,
                maestro.display()
            ));
            maestro
        }
        None => {
            fetch::install_maestro_release(log, words)?;
            refresh_paths();
            maestro().ok_or_else(|| words.maestro_cli_not_found.clone())?
        }
    };
    let java_env = format!("JAVA_HOME={}", java.display());
    let developer_env = crate::features::devices::xcode_developer_dir()
        .map(|dir| format!("DEVELOPER_DIR={}", dir.display()));
    let maestro = maestro.to_string_lossy();
    let mut args = vec!["mcp", "add", SERVER, "--env", &java_env];
    if let Some(developer_env) = &developer_env {
        log(format!(
            "{} ({developer_env}).",
            words.maestro_developer_dir
        ));
        args.extend(["--env", developer_env]);
    }
    args.extend(["--description", DESCRIPTION, "--"]);
    // A batch file only starts through cmd.exe.
    if cfg!(windows) {
        args.extend(["cmd", "/c"]);
    }
    args.extend([maestro.as_ref(), "mcp"]);
    log(format!(
        "{} (gentle-shell mcp add maestro)…",
        words.maestro_connecting
    ));
    run_logged(
        spec.launcher_command(&args),
        "gentle-shell mcp add",
        log,
        words,
    )?;
    refresh_paths();
    if is_registered(&pi_rpc::resolve_homes().agent) {
        log(words.maestro_done.clone());
        Ok(())
    } else {
        Err(words.maestro_added_not_in_home.clone())
    }
}

// ── In a backend ───────────────────────────────────────────────────────────
//
// Where agents run in a WSL distro, a VM or a container, Maestro runs there
// too: the app downloads and verifies the Linux Java runtime and CLI here,
// copies them to `~/.local/share/gentle-shell-gpui` there, and registers the
// server with that backend's Gentle Shell. It reaches the devices that
// environment sees (Chromium pages; an emulator its `adb` reaches).

/// Finds the CLI (the app's, the PATH's, `~/.maestro`) and a Java 17+ home
/// (the app's, `JAVA_HOME`, the PATH's) in the backend.
const REMOTE_LOOK: &str = r#"t="$1"; for c in "$t/maestro/bin/maestro" "$(command -v maestro 2>/dev/null)" "$HOME/.maestro/bin/maestro"; do if [ -n "$c" ] && [ -x "$c" ]; then echo "cli=$c"; break; fi; done; j="$(command -v java 2>/dev/null)"; [ -n "$j" ] && j="$(dirname "$(dirname "$(readlink -f "$j")")")"; for h in "$t/java" "$JAVA_HOME" "$j"; do if [ -n "$h" ] && [ -f "$h/release" ]; then echo "java=$h"; grep '^JAVA_VERSION=' "$h/release"; break; fi; done"#;

fn remote_status(choice: &Backend) -> Option<MaestroStatus> {
    let toolchain = backend::toolchain(choice)?;
    let (_, out) = backend::run(choice, "sh", &["-c", REMOTE_LOOK, "sh", &toolchain])?;
    let field = |key: &str| {
        out.lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::to_string)
    };
    let cli = field("cli=").map(PathBuf::from);
    let java = field("java=")
        .zip(java_release_major(&out))
        .map(|(home, major)| (PathBuf::from(home), major));
    let connected = super::launcher_home()
        .and_then(|home| backend::read(choice, &format!("{home}/mcp.json")))
        .is_some_and(|text| registered(&text));
    Some(MaestroStatus {
        app_owned: cli.as_deref() == Some(Path::new(&format!("{toolchain}/maestro/bin/maestro"))),
        cli,
        java: java.filter(|(_, major)| *major >= MIN_JAVA),
        connected,
    })
}

/// Fill `here` with `fill`, copy it to `there` in the backend and mark
/// `executables` (globs) runnable: Windows keeps no Unix modes. `copying` is
/// the line the log shows once it is here.
fn copy_in(
    choice: &Backend,
    here: &Path,
    there: &str,
    executables: &str,
    copying: String,
    fill: impl FnOnce(&Path) -> Result<(), String>,
    log: &Log,
) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(here);
    let done = fill(here).and_then(|()| {
        log(copying);
        backend::put_dir(choice, here, there)
    });
    let _ = std::fs::remove_dir_all(here);
    done?;
    let script = format!(r#"cd "$1" && chmod +x {executables} 2>/dev/null; true"#);
    backend::run(choice, "sh", &["-c", &script, "sh", there]);
    Ok(())
}

fn remote_install(choice: &Backend, log: &Log, words: &Words) -> Result<(), String> {
    let label = backend::name(choice);
    let spec = launcher(words)?;
    let toolchain =
        backend::toolchain(choice).ok_or_else(|| format!("{} {label}.", words.error_reach))?;
    let local = |what: &str| {
        toolchain_dir()
            .ok_or_else(|| words.no_data_dir.clone())
            .map(|dir| dir.join(format!(".backend-{what}-{}", std::process::id())))
    };
    let found = remote_status(choice).ok_or_else(|| format!("{} {label}.", words.error_reach))?;
    let java = match found.java {
        Some((home, _)) => {
            log(format!(
                "{} {} {} {label}.",
                words.maestro_using_java,
                home.display(),
                words.remote_in
            ));
            home.to_string_lossy().into_owned()
        }
        None => {
            let arch = backend::arch(choice).ok_or_else(|| {
                format!(
                    "{} {label}{}",
                    words.remote_no_arch_prefix, words.remote_no_arch_suffix
                )
            })?;
            let there = format!("{toolchain}/java");
            copy_in(
                choice,
                &local("java")?,
                &there,
                "bin/* lib/jspawnhelper",
                format!(
                    "{} {} {} {there} {} {label}…",
                    words.maestro_copying_the, words.java_runtime, words.remote_to, words.remote_in
                ),
                |here| fetch::install_java_runtime_into(here, "linux", arch, log, words),
                log,
            )?;
            there
        }
    };
    let maestro = match found.cli {
        Some(cli) => {
            log(format!(
                "{} {} {} {label}.",
                words.maestro_using_cli,
                cli.display(),
                words.remote_in
            ));
            cli.to_string_lossy().into_owned()
        }
        None => {
            let there = format!("{toolchain}/maestro");
            copy_in(
                choice,
                &local("maestro")?,
                &there,
                "bin/*",
                format!(
                    "{} Maestro {} {there} {} {label}…",
                    words.maestro_copying_the, words.remote_to, words.remote_in
                ),
                |here| fetch::install_maestro_into(here, log, words),
                log,
            )?;
            format!("{there}/bin/maestro")
        }
    };
    let java_env = format!("JAVA_HOME={java}");
    let args = [
        "mcp",
        "add",
        SERVER,
        "--env",
        &java_env,
        "--description",
        DESCRIPTION,
        "--",
        &maestro,
        "mcp",
    ];
    log(format!(
        "{} {} {label} (gentle-shell mcp add maestro)…",
        words.maestro_connecting, words.remote_in
    ));
    run_logged(
        spec.launcher_command(args),
        "gentle-shell mcp add",
        log,
        words,
    )?;
    if remote_status(choice).is_some_and(|status| status.connected) {
        log(words.maestro_done.clone());
        Ok(())
    } else {
        Err(format!("{} {label}.", words.maestro_added_not_in_prefix))
    }
}

fn remote_remove(choice: &Backend, log: &Log, words: &Words) -> Result<(), String> {
    if remote_status(choice).is_some_and(|status| status.connected) {
        disconnect(log, words)?;
    }
    let toolchain = backend::toolchain(choice)
        .ok_or_else(|| format!("{} {}.", words.error_reach, backend::name(choice)))?;
    log(format!(
        "{} {}…",
        words.maestro_deleting_both,
        backend::name(choice)
    ));
    match backend::run(
        choice,
        "sh",
        &["-c", r#"rm -rf "$1/maestro" "$1/java""#, "sh", &toolchain],
    ) {
        Some((true, _)) => Ok(()),
        _ => Err(format!(
            "{} {}.",
            words.maestro_cant_delete_both,
            backend::name(choice)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_release_majors() {
        assert_eq!(
            java_release_major("IMPLEMENTOR=\"Eclipse\"\nJAVA_VERSION=\"21.0.5\"\n"),
            Some(21)
        );
        assert_eq!(java_release_major("JAVA_VERSION=\"17\""), Some(17));
        assert_eq!(java_release_major("JAVA_VERSION=\"1.8.0_402\""), Some(8));
        assert_eq!(java_release_major("OS_NAME=Darwin"), None);
    }

    #[test]
    fn server_line_from_mcp_list() {
        let list = "other: failed (spawn ENOENT)\nmaestro: connected, 10 tools (codemode, global)\n  /x/maestro mcp\n";
        assert_eq!(
            server_line(list).as_deref(),
            Some("maestro: connected, 10 tools (codemode, global)")
        );
        assert_eq!(server_line("No MCP servers configured."), None);
    }

    #[test]
    fn registration_reads_pi_mcp_json() {
        assert!(registered(
            r#"{"mcpServers":{"maestro":{"command":"maestro","args":["mcp"]}}}"#
        ));
        assert!(!registered(
            r#"{"mcpServers":{"maestro":{"command":"maestro","enabled":false}}}"#
        ));
        assert!(!registered(r#"{"mcpServers":{"other":{"command":"x"}}}"#));
        assert!(!registered("not json"));
    }
}
