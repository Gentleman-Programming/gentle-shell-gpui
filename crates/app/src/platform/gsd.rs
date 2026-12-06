//! `gsd`: the user's command for opening Gentle Shell Desktop from a
//! terminal, like `gs` opens Gentle Shell. `gsd` opens the current folder as
//! a workspace and `gsd <folder>` that folder; with the app already running,
//! the single-instance server switches its window to that workspace.
//!
//! The command is a generated shim that runs this executable with `--cwd`
//! and returns to the prompt at once for normal launches. Workspace commands
//! run synchronously so their output and exit status reach the calling shell.
//! Unlike the agents' shims it goes on
//! the user's own PATH, but only when they ask (palette → Install `gsd`
//! command) or through the Windows installer, which ships its own copy.

use std::path::{Path, PathBuf};

/// The line that marks a `gsd` file as ours, so it is never overwritten or
/// refreshed when it belongs to something else.
const MARKER: &str = "gentle-shell-gpui gsd shim";

/// Where the app keeps the shim: `~/.local/bin` on macOS and Linux (usually on
/// PATH already), its own data folder on Windows.
fn shim_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        Some(crate::shared::data_dir::app()?.join("bin").join("gsd.cmd"))
    }
    #[cfg(not(windows))]
    {
        Some(dirs::home_dir()?.join(".local").join("bin").join("gsd"))
    }
}

#[cfg(windows)]
fn shim_body(exe: &Path) -> String {
    // `start` returns to the prompt instead of waiting for the window; cmd.exe
    // would expand a `%` in the path.
    let exe = exe.to_string_lossy().replace('%', "%%");
    format!(
        "@echo off\r\nrem {MARKER}\r\nif \"%~1\"==\"workspace\" goto workspace\r\nif \"%~1\"==\"t\" goto tab\r\nif \"%~1\"==\"a\" goto tab\r\nstart \"\" \"{exe}\" --cwd %*\r\nexit /b %errorlevel%\r\n:workspace\r\n\"{exe}\" %*\r\nexit /b %errorlevel%\r\n:tab\r\n\"{exe}\" --tab %*\r\nexit /b %errorlevel%\r\n"
    )
}

#[cfg(not(windows))]
fn shim_body(exe: &Path) -> String {
    let exe = exe.to_string_lossy().replace('\'', "'\\''");
    format!(
        "#!/bin/sh\n# {MARKER}\ncase \"$1\" in\n  workspace) exec '{exe}' \"$@\" ;;\n  t|a) exec '{exe}' --tab \"$@\" ;;\nesac\n'{exe}' --cwd \"$@\" >/dev/null 2>&1 &\n"
    )
}

fn is_ours(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|body| body.contains(MARKER))
}

/// The local shell may append to PATH in its profile, after our fallback.
/// Only that fallback yields to a foreign gsd; never change the user's shim.
pub(super) fn write_terminal_shim(path: &Path, exe: &Path) -> std::io::Result<()> {
    let body = shim_body(exe);
    #[cfg(unix)]
    let body = body.replacen(
        "#!/bin/sh\n",
        &format!(
            r#"#!/bin/sh
remaining=$PATH:
while [ -n "$remaining" ]; do
    dir=${{remaining%%:*}}
    remaining=${{remaining#*:}}
    case $dir in /*) ;; *) dir=./$dir ;; esac
    candidate=$dir/gsd
    [ -f "$candidate" ] && [ -x "$candidate" ] || continue
    [ "$candidate" -ef "$0" ] && continue
    command -p grep -Fqx '# {MARKER}' 2>/dev/null < "$candidate" && break
    exec "$candidate" "$@"
done
"#
        ),
        1,
    );
    write_shim_body(path, body)
}

fn write_shim(path: &Path, exe: &Path) -> std::io::Result<()> {
    write_shim_body(path, shim_body(exe))
}

fn write_shim_body(path: &Path, body: String) -> std::io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(body.as_str()) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// At startup: point an installed shim at this executable again (an update
/// or a moved app changes its path). Never creates one, and an isolated copy
/// (`GENTLE_SHELL_GPUI_DATA_DIR`) leaves the user's `gsd` alone.
pub fn refresh() {
    if crate::shared::data_dir::overridden() {
        return;
    }
    let (Some(path), Ok(exe)) = (shim_path(), std::env::current_exe()) else {
        return;
    };
    if is_ours(&path) {
        let _ = write_shim(&path, &exe);
    }
}

/// Palette → Install `gsd` command. Blocking (Windows edits the user PATH
/// through PowerShell): call off the UI thread. The text says what happened.
pub fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The Windows installer ships `bin\gsd.cmd` next to the exe: only make
    // sure its folder is on PATH.
    #[cfg(windows)]
    if let Some(bin) = exe.parent().map(|dir| dir.join("bin"))
        && bin.join("gsd.cmd").is_file()
    {
        return add_to_path(&bin);
    }
    let path = shim_path().ok_or("This system has no home or app data folder.")?;
    if path.exists() && !is_ours(&path) {
        return Err(format!(
            "{} already exists and isn't Gentle Shell Desktop's; remove it first.",
            path.display()
        ));
    }
    write_shim(&path, &exe).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    let dir = path.parent().unwrap_or(&path);
    add_to_path(dir)
}

#[cfg(windows)]
fn add_to_path(dir: &Path) -> Result<String, String> {
    // Read and write the raw value: `[Environment]::SetEnvironmentVariable`
    // would expand `%USERPROFILE%`-style entries for good. Setting and
    // clearing a dummy variable through it broadcasts the change, so new
    // terminals see it without signing out.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$dir = $env:GSD_DIR
$key = Get-Item 'HKCU:\Environment'
$raw = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$entries = @($raw -split ';' | Where-Object { $_ -ne '' })
if ($entries | Where-Object { $_.TrimEnd('\') -ieq $dir.TrimEnd('\') }) { 'present'; exit 0 }
$value = (@($entries) + $dir) -join ';'
[Microsoft.Win32.Registry]::SetValue('HKEY_CURRENT_USER\Environment', 'Path', $value, 'ExpandString')
[Environment]::SetEnvironmentVariable('GSD_PATH_BROADCAST', '1', 'User')
[Environment]::SetEnvironmentVariable('GSD_PATH_BROADCAST', $null, 'User')
'added'
"#;
    let out = pi_rpc::command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("GSD_DIR", dir)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Could not run PowerShell: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Could not add {} to your PATH: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(
        if String::from_utf8_lossy(&out.stdout).trim() == "present" {
            "gsd is installed. Type gsd in any folder to open it here.".into()
        } else {
            "gsd is installed. Open a new terminal and type gsd in any folder.".into()
        },
    )
}

#[cfg(not(windows))]
fn add_to_path(dir: &Path) -> Result<String, String> {
    let on_path =
        std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|p| p == dir));
    Ok(if on_path {
        "gsd is installed. Type gsd in any folder to open it here.".into()
    } else {
        format!(
            "gsd is installed in {}, which isn't on your PATH yet: add it in your shell profile.",
            dir.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{is_ours, shim_body, write_shim};

    #[test]
    fn shim_passes_cwd_and_is_recognized_as_ours() {
        let dir = std::env::temp_dir().join(format!("gsd-shim-test-{}", std::process::id()));
        let path = dir.join("gsd");
        let exe = std::path::Path::new("/Apps/Gentle Shell/gentle-shell-gpui");
        write_shim(&path, exe).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(body, shim_body(exe));
        assert!(body.contains("--cwd") && body.contains("Gentle Shell"));
        assert!(body.contains("workspace") && body.contains("exit /b") == cfg!(windows));
        assert!(is_ours(&path));

        // Someone else's `gsd` is never taken for ours.
        std::fs::write(&path, "#!/bin/sh\necho other\n").unwrap();
        assert!(!is_ours(&path));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_shim_escapes_percent_and_returns_to_the_prompt() {
        let body = shim_body(std::path::Path::new(r"C:@%\Gentle Shell\gs.exe"));
        assert!(body.contains(r#"start "" "C:@%%\Gentle Shell\gs.exe" --cwd %*"#));
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shim_quotes_the_path_and_runs_in_the_background() {
        let body = shim_body(std::path::Path::new("/Apps/It's/gs"));
        assert!(body.contains(r#"'/Apps/It'\''s/gs' --cwd "$@" >/dev/null 2>&1 &"#));
    }

    #[cfg(unix)]
    #[test]
    fn gsd_dispatches_shell_words_and_preserves_folder_launches() {
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};

        let scratch = crate::TestDir::new();
        let exe = scratch.0.join("Desktop's executable");
        fs::write(
            &exe,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > args\necho out\necho err >&2\nexit 17\n",
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        // Wait for detached folder launches to finish recording their argv, but
        // check the status of the shim itself, not the status of `wait`.
        let script = format!("{}\nstatus=$?; wait; exit \"$status\"", shim_body(&exe));
        for (args, expected, synchronous) in [
            (vec![], "--cwd\n", false),
            (vec!["my folder"], "--cwd\nmy folder\n", false),
            (vec!["./t"], "--cwd\n./t\n", false),
            (vec!["./a"], "--cwd\n./a\n", false),
            (
                vec!["workspace", "list", "--json"],
                "workspace\nlist\n--json\n",
                true,
            ),
            (vec!["t"], "--tab\nt\n", true),
            (vec!["a"], "--tab\na\n", true),
            (vec!["t", "foo"], "--tab\nt\nfoo\n", true),
        ] {
            let out = Command::new("/bin/sh")
                .args(["-c", &script, "gsd"])
                .args(&args)
                .current_dir(&scratch.0)
                .output()
                .unwrap();
            assert_eq!(
                fs::read_to_string(scratch.0.join("args")).unwrap(),
                expected,
                "{args:?}"
            );
            assert_eq!(out.status.code(), Some(if synchronous { 17 } else { 0 }));
            assert_eq!(
                out.stdout,
                if synchronous { "out\n" } else { "" }.as_bytes()
            );
            assert_eq!(
                out.stderr,
                if synchronous { "err\n" } else { "" }.as_bytes()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn terminal_gsd_yields_to_the_first_foreign_executable() {
        use super::write_terminal_shim;
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};

        let scratch = crate::TestDir::new();
        let fallback = scratch.0.join("terminal bin/gsd");
        let desktop = scratch.0.join("Desktop");
        let executable = |path: &std::path::Path, body: &str| {
            fs::write(path, body).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        };
        executable(&desktop, "#!/bin/sh\nprintf 'Desktop:<%s>\\n' \"$@\"\n");
        write_terminal_shim(&fallback, &desktop).unwrap();
        // A trailing empty PATH entry denotes the current directory.
        let run = || {
            Command::new(&fallback)
                .env("PATH", format!("{}:", fallback.parent().unwrap().display()))
                .current_dir(&scratch.0)
                .args(["t", "two words", ""])
                .output()
                .unwrap()
        };
        let assert_desktop = || {
            let out = run();
            assert_eq!(out.status.code(), Some(0));
            assert_eq!(
                out.stdout,
                b"Desktop:<--tab>\nDesktop:<t>\nDesktop:<two words>\nDesktop:<>\n"
            );
            assert!(out.stderr.is_empty());
        };
        assert_desktop();
        let other = scratch.0.join("gsd");
        write_shim(&other, &scratch.0.join("missing Desktop")).unwrap();
        assert_desktop();
        executable(
            &other,
            "#!/bin/sh\nprintf '<%s>\\n' \"$@\"\nprintf 'foreign\\n' >&2\nexit 23\n",
        );
        let out = run();
        assert_eq!(out.status.code(), Some(23));
        assert_eq!(out.stdout, b"<t>\n<two words>\n<>\n");
        assert_eq!(out.stderr, b"foreign\n");
    }

    #[test]
    fn rewriting_the_same_shim_leaves_it_untouched() {
        let dir = std::env::temp_dir().join(format!("gsd-idem-test-{}", std::process::id()));
        let path = dir.join("gsd");
        let exe = std::path::Path::new("/x/gs");
        write_shim(&path, exe).unwrap();
        let first = std::fs::metadata(&path).unwrap().modified().unwrap();
        write_shim(&path, exe).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
