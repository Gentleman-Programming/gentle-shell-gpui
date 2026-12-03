//! Automatic SSH discovery using the remote account's installation locator.
//! No local bridge or remote PATH dependency; never accepts an unknown host key.
use std::{process::Stdio, sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use smol::{Timer, future, io::AsyncReadExt as _, process::Command};

use super::{askpass::{self, PreparedCommand, Secret}, installation::WINDOWS_LOCATOR_SCRIPT};

const LIMIT: u64 = 16 * 1024;
const UNIX_PROBE: &str = r#"
set -eu
uid=$(id -u) || exit 44
home=$HOME
if command -v getent >/dev/null 2>&1; then
  account=$(getent passwd "$uid" | cut -d: -f6)
  if [ -n "$account" ]; then home=$account; fi
fi
root=$home/.local/state/gentle-session-bridge
file=$root/installation.json
[ -e "$file" ] || exit 43
[ -d "$root" ] && [ ! -L "$root" ] && [ -f "$file" ] && [ ! -L "$file" ] || exit 44
for p in "$root" "$file"; do
  owner=$(stat -c %u "$p" 2>/dev/null || stat -f %u "$p") || exit 44
  mode=$(stat -c %a "$p" 2>/dev/null || stat -f %Lp "$p") || exit 44
  [ "$owner" = "$uid" ] || exit 44
  case "$mode" in *00) ;; *) exit 44 ;; esac
done
head -c 16385 "$file"
"#;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Locator {
    schema_version: u32,
    protocol_version: u32,
    package_version: String,
    platform: String,
    node: String,
    cli: String,
    registry: String,
}

pub(super) fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 255 || host.starts_with('-') {
        return false;
    }
    let mut parts = host.split('@');
    let first = parts.next().unwrap_or_default();
    let second = parts.next();
    let valid = |s: &str| {
        !s.is_empty()
            && s.as_bytes()[0].is_ascii_alphanumeric()
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-:".contains(&b))
    };
    valid(first) && second.is_none_or(valid) && parts.next().is_none()
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn powershell(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {}",
        STANDARD.encode(bytes)
    )
}

fn ssh(host: &str, script: &str, password: Option<&Arc<Secret>>) -> Result<PreparedCommand, String> {
    if !valid_host(host) {
        return Err("Invalid SSH alias or user@host".into());
    }
    let mut native = std::process::Command::new("ssh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        native.creation_flags(0x08000000);
    }
    if password.is_some() {
        // Password mode is direct user@host only. Do not let a proxy,
        // jump host, or a multiplexed connection consume this credential.
        native.args([
            "-F", "none", "-o", "BatchMode=no", "-o", "PreferredAuthentications=password",
            "-o", "PasswordAuthentication=yes", "-o", "PubkeyAuthentication=no",
            "-o", "KbdInteractiveAuthentication=no", "-o", "NumberOfPasswordPrompts=1",
            "-o", "ControlMaster=no", "-o", "ControlPath=none",
        ]);
    } else {
        native.args(["-o", "BatchMode=yes"]);
    }
    native.args([
        "-T", "-o", "StrictHostKeyChecking=yes",
        "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5",
        "-o", "ServerAliveCountMax=3", "-o", "ClearAllForwardings=yes",
        "-o", "ForwardAgent=no", "-o", "ForwardX11=no", "-o", "PermitLocalCommand=no",
        "--", host, script,
    ]);
    let mut command = Command::from(native);
    command.stderr(Stdio::null()).kill_on_drop(true);
    match password {
        Some(password) => askpass::prepare(command, password.clone()),
        None => Ok(command.into()),
    }
}

async fn probe(host: &str, script: &str, password: Option<&Arc<Secret>>) -> Result<(Option<i32>, Vec<u8>), String> {
    let mut command = ssh(host, script, password)?;
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    future::race(
        async {
            let mut child = command.spawn().map_err(|e| format!("Could not start OpenSSH: {e}"))?;
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing SSH stdout")?.take(LIMIT + 1)
                .read_to_end(&mut bytes).await.map_err(|e| e.to_string())?;
            if bytes.len() as u64 > LIMIT {
                return Err("Remote installation locator exceeds size limit".into());
            }
            let status = child.status().await.map_err(|e| e.to_string())?;
            Ok((status.code(), bytes))
        },
        async {
            Timer::after(Duration::from_secs(25)).await;
            Err("SSH installation probe timed out".into())
        },
    ).await
}

fn parse(bytes: &[u8]) -> Result<Locator, String> {
    if bytes.len() as u64 > LIMIT {
        return Err("Remote installation locator exceeds size limit".into());
    }
    let locator: Locator = serde_json::from_slice(bytes)
        .map_err(|_| "Invalid remote installation locator; check SSH stdout")?;
    let windows = locator.platform == "win32";
    let absolute = |p: &str| {
        let b = p.as_bytes();
        if p.len() > 4096 || p.chars().any(char::is_control) {
            return false;
        }
        if windows {
            b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':'
                && matches!(b[2], b'\\' | b'/') && !p.contains('"')
        } else {
            p.starts_with('/')
        }
    };
    if locator.schema_version != 1 || locator.protocol_version != 1
        || locator.package_version.is_empty()
        || !matches!(locator.platform.as_str(), "linux" | "darwin" | "win32")
        || ![&locator.node, &locator.cli, &locator.registry].iter().all(|p| absolute(p))
        || ![".js", ".mjs", ".ts"].iter().any(|ext| locator.cli.ends_with(ext))
    {
        return Err("Incompatible remote bridge installation".into());
    }
    Ok(locator)
}

async fn unix_host(host: &str, password: Option<&Arc<Secret>>) -> Result<bool, String> {
    let (code, platform) = probe(host, "uname -s", password).await?;
    if code == Some(255) {
        return Err("SSH connection failed. Verify the alias, authentication and host key.".into());
    }
    Ok(code == Some(0)
        && matches!(std::str::from_utf8(&platform).unwrap_or_default().trim(), "Linux" | "Darwin"))
}

pub(super) async fn install_command(
    host: &str, source: &str, password: Option<&Arc<Secret>>,
) -> Result<(PreparedCommand, bool), String> {
    if !super::installer::valid_source(source) {
        return Err("Invalid pinned bridge package source".into());
    }
    let unix = unix_host(host, password).await?;
    let command = if super::installer::is_bundled(source) {
        if unix { format!("sh -c {}", quote(super::installer::bundled_unix_command())) }
        else { super::installer::bundled_windows_command() }
    } else if unix {
        format!("cd \"$HOME\" && GIT_TERMINAL_PROMPT=0 npm_config_include=dev gentle-shell install {}", quote(source))
    } else {
        super::installer::windows_ssh_install_command(source)
    };
    Ok((ssh(host, &command, password)?, !unix))
}

async fn resolve(host: &str, password: Option<&Arc<Secret>>) -> Result<Locator, String> {
    // Probe with a fixed, simple command first.
    let unix = unix_host(host, password).await?;
    resolve_platform(host, password, unix).await
}

async fn resolve_platform(host: &str, password: Option<&Arc<Secret>>, unix: bool) -> Result<Locator, String> {
    let (code, bytes) = if unix {
        probe(host, &format!("sh -c {}", quote(UNIX_PROBE)), password).await?
    } else {
        probe(host, &powershell(WINDOWS_LOCATOR_SCRIPT), password).await?
    };
    match code {
        Some(0) => {
            let locator = parse(&bytes)?;
            if (locator.platform == "win32") == unix {
                return Err("Remote platform mismatch".into());
            }
            Ok(locator)
        }
        Some(3 | 43) => Err("Remote bridge not registered. Start Gentle Shell with the updated extension.".into()),
        Some(44) => Err("Unsafe remote bridge installation locator".into()),
        Some(255) => Err("SSH connection failed. Verify the alias, authentication and host key.".into()),
        _ => Err("Remote bridge locator unavailable or unsafe".into()),
    }
}

pub(super) async fn inspect_bridge(host: &str, password: Option<&Arc<Secret>>) -> super::diagnostics::BridgeStatus {
    use super::diagnostics::{self, BridgeStatus};
    let unix = match unix_host(host, password).await {
        Ok(unix) => unix,
        Err(error) => return BridgeStatus::Unverified(error),
    };
    let (root, registered) = match resolve_platform(host, password, unix).await {
        Ok(locator) => {
            // Remote paths must not be interpreted with the local OS's Path.
            let Some((parent, _)) = locator.cli.rsplit_once(['/', '\\']) else {
                return BridgeStatus::Unverified("Invalid remote package root".into());
            };
            let Some((root, _)) = parent.rsplit_once(['/', '\\']) else {
                return BridgeStatus::Unverified("Invalid remote package root".into());
            };
            (root.to_owned(), true)
        }
        Err(error) if diagnostics::missing_locator(&error) => (String::new(), false),
        Err(error) => return BridgeStatus::Unverified(error),
    };
    let script = if unix {
        format!("sh -c {} bridge-probe {}", quote(&diagnostics::unix_probe_script()), quote(&root))
    } else {
        // UTF-8 avoids cmd.exe's 8191 character command limit.
        let script = format!("$registeredRoot={}\n{}", ps_quote(&root), diagnostics::WINDOWS_SCRIPT);
        let encoded = STANDARD.encode(script.as_bytes());
        format!("powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}'))))\"")
    };
    match probe(host, &script, password).await {
        Ok((Some(255), _)) => BridgeStatus::Unverified("SSH connection failed".into()),
        Ok((code, bytes)) => diagnostics::decode(code, &bytes, !unix, registered),
        Err(error) => BridgeStatus::Unverified(error),
    }
}

fn invocation(locator: &Locator, operation: &str, id: Option<&str>) -> Result<String, String> {
    if !matches!((operation, id), ("list", None) | ("attach" | "watch" | "watch-live" | "prompt" | "abort" | "advanced", Some(_))) {
        return Err("Invalid remote desktop operation".into());
    }
    if let Some(id) = id
        && (id.len() != 36
            || !id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            }))
    {
        return Err("Invalid remote session ID".into());
    }
    let op = format!("desktop-{operation}");
    if locator.platform == "win32" {
        // Process.Start inherits binary stdio; PowerShell must not pipe it.
        let args = format!("--experimental-strip-types \"{}\" {}{}", locator.cli, op,
            id.map_or_else(String::new, |id| format!(" {id}")));
        Ok(powershell(&format!(
            "$ErrorActionPreference='Stop'; $env:GENTLE_BRIDGE_DESKTOP_REGISTRY={}; \
             $i=New-Object System.Diagnostics.ProcessStartInfo; \
             $i.FileName={}; $i.Arguments={}; $i.UseShellExecute=$false; \
             $p=[System.Diagnostics.Process]::Start($i); $p.WaitForExit(); exit $p.ExitCode",
            ps_quote(&locator.registry), ps_quote(&locator.node), ps_quote(&args)
        )))
    } else {
        let mut command = format!(
            "GENTLE_BRIDGE_DESKTOP_REGISTRY={} {} --experimental-strip-types {} {}",
            quote(&locator.registry), quote(&locator.node), quote(&locator.cli), quote(&op)
        );
        if let Some(id) = id {
            command.push(' ');
            command.push_str(&quote(id));
        }
        Ok(command)
    }
}

pub(super) async fn command(
    host: &str,
    operation: &str,
    id: Option<&str>,
    password: Option<&Arc<Secret>>,
) -> Result<PreparedCommand, String> {
    let locator = resolve(host, password).await?;
    ssh(host, &invocation(&locator, operation, id)?, password)
}

/// Execute a fixed Node filesystem helper using the registered remote Node.
pub(super) async fn file_request(host: &str, cwd: &str, password: Option<&Arc<Secret>>, request: serde_json::Value) -> Result<serde_json::Value, String> {
    use smol::io::AsyncWriteExt as _;
    const LIMIT: u64 = 8 * 1024 * 1024;
    let locator = resolve(host, password).await?;
    let script = include_str!("remote_files.cjs");
    let command = if locator.platform == "win32" {
        if !windows_git_path(cwd) { return Err("Remote filesystem platform mismatch".into()); }
        let args = ["-e", script].into_iter().map(windows_arg).collect::<Vec<_>>().join(" ");
        powershell(&format!("$ErrorActionPreference='Stop'; $i=New-Object System.Diagnostics.ProcessStartInfo; $i.FileName={}; $i.Arguments={}; $i.UseShellExecute=$false; $p=[System.Diagnostics.Process]::Start($i); $p.WaitForExit(); exit $p.ExitCode", ps_quote(&locator.node), ps_quote(&args)))
    } else {
        if !cwd.starts_with('/') { return Err("Remote filesystem platform mismatch".into()); }
        let inner = format!("exec {} -e {}", quote(&locator.node), quote(script));
        format!("sh -c {}", quote(&inner))
    };
    let payload = serde_json::to_vec(&serde_json::json!({"root":cwd,"request":request})).map_err(|e| e.to_string())?;
    if payload.len() as u64 > LIMIT { return Err("Remote filesystem request exceeds limit".into()); }
    let mut command = ssh(host, &command, password)?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    future::race(async {
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let mut stdin = child.stdin.take().ok_or("Missing SSH stdin")?;
        let mut stdout = child.stdout.take().ok_or("Missing SSH stdout")?.take(LIMIT + 1);
        let mut stderr = child.stderr.take().ok_or("Missing SSH stderr")?.take(LIMIT + 1);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let write = async { stdin.write_all(&payload).await?; drop(stdin); Ok::<(), std::io::Error>(()) };
        let (written, (read_out, read_err)) = future::zip(write, future::zip(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err))).await;
        written.map_err(|e| e.to_string())?;
        read_out.map_err(|e| e.to_string())?;
        read_err.map_err(|e| e.to_string())?;
        if out.len() as u64 > LIMIT || err.len() as u64 > LIMIT { return Err("Remote filesystem response exceeds limit".into()); }
        let status = child.status().await.map_err(|e| e.to_string())?;
        if !status.success() { return Err(format!("Remote filesystem SSH failed: {}", String::from_utf8_lossy(&err).trim())); }
        let value: serde_json::Value = serde_json::from_slice(&out).map_err(|_| "Invalid remote filesystem response")?;
        if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) { return Err(error.to_owned()); }
        value.get("data").cloned().ok_or("Missing remote filesystem result".into())
    }, async {
        Timer::after(Duration::from_secs(60)).await;
        Err("Remote filesystem operation timed out. Refresh before retrying.".into())
    }).await
}

/// Interactive SSH runs in the native terminal's PTY. Passwords are typed
/// into OpenSSH itself, never injected into the terminal or placed in argv.
pub(super) fn terminal_argv(host: &str, cwd: &str, password_auth: bool) -> Result<Vec<String>, String> {
    if !valid_host(host) || cwd.chars().any(char::is_control) || !(cwd.starts_with('/') || windows_git_path(cwd)) {
        return Err("Invalid SSH terminal destination".into());
    }
    let command = if windows_git_path(cwd) {
        let script = format!("$ErrorActionPreference='Stop'; try {{ Set-Location -LiteralPath {} }} catch {{ [Console]::Error.WriteLine($_); exit 1 }}", ps_quote(cwd));
        let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        format!("powershell.exe -NoLogo -NoProfile -NoExit -EncodedCommand {}", STANDARD.encode(bytes))
    } else {
        let script = format!("cd -- {} && exec \"${{SHELL:-/bin/sh}}\" -l", quote(cwd));
        format!("sh -c {}", quote(&script))
    };
    let mut argv = vec!["ssh".to_owned()];
    if password_auth {
        argv.extend(["-F", "none", "-o", "PreferredAuthentications=password", "-o", "PubkeyAuthentication=no",
            "-o", "KbdInteractiveAuthentication=no", "-o", "NumberOfPasswordPrompts=1", "-o", "ControlMaster=no", "-o", "ControlPath=none"].map(str::to_owned));
    }
    argv.extend(["-tt", "-o", "BatchMode=no", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10",
        "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3", "-o", "ClearAllForwardings=yes",
        "-o", "ForwardAgent=no", "-o", "ForwardX11=no", "-o", "PermitLocalCommand=no", "--", host].map(str::to_owned));
    argv.push(command);
    Ok(argv)
}

/// Classify paths on the remote host independently of the desktop OS.
pub(super) fn windows_git_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')
}

/// Quote a Windows argv element for ProcessStartInfo.Arguments. Quotes
/// and backslashes are encoded for the child CRT, not the command shell.
fn windows_arg(value: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for ch in value.chars() {
        if ch == '\\' { slashes += 1; continue; }
        if ch == '"' {
            out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
        } else {
            out.extend(std::iter::repeat_n('\\', slashes));
        }
        slashes = 0;
        out.push(ch);
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

fn git_remote_command(cwd: &str, args: &[&str]) -> Result<String, String> {
    if windows_git_path(cwd) {
        if cwd.chars().any(char::is_control) || args.is_empty() || args.iter().any(|arg| arg.contains('\0')) {
            return Err("Invalid remote Git path or arguments".into());
        }
        let arguments = ["--no-pager", "-C", cwd].into_iter().chain(args.iter().copied())
            .map(windows_arg).collect::<Vec<_>>().join(" ");
        return Ok(powershell(&format!(
            "$ErrorActionPreference='Stop'; $env:GIT_TERMINAL_PROMPT='0'; \
             $i=New-Object System.Diagnostics.ProcessStartInfo; \
             $i.FileName='git.exe'; $i.Arguments={}; $i.UseShellExecute=$false; \
             $p=[System.Diagnostics.Process]::Start($i); $p.WaitForExit(); exit $p.ExitCode",
            ps_quote(&arguments)
        )));
    }
    Ok(format!("sh -c {}", quote(&git_script(cwd, args)?)))
}

/// Git paths belong to the SSH host, not to the desktop's filesystem.
fn git_script(cwd: &str, args: &[&str]) -> Result<String, String> {
    if !cwd.starts_with('/') || cwd.chars().any(char::is_control) {
        return Err("Remote Git currently requires an absolute Unix repository path".into());
    }
    if args.is_empty() || args.iter().any(|arg| arg.contains('\0')) {
        return Err("Invalid Git arguments".into());
    }
    let mut script = format!(
        "exec env GIT_TERMINAL_PROMPT=0 git --no-pager -C {}",
        quote(cwd)
    );
    for arg in args {
        script.push(' ');
        script.push_str(&quote(arg));
    }
    Ok(script)
}

/// Execute Git against an explicit SSH target. Never fall back to desktop Git.
/// Bound both output streams; dropping the child on a timeout closes the SSH
/// transport. A timed-out write is never retried automatically.
pub(super) async fn git_output(
    host: &str,
    cwd: &str,
    args: &[&str],
    password: Option<&Arc<Secret>>,
) -> Result<String, String> {
    const GIT_LIMIT: u64 = 16 * 1024 * 1024;
    let script = git_remote_command(cwd, args)?;
    let mut command = ssh(host, &script, password)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    future::race(
        async {
            let mut child = command.spawn().map_err(|e| format!("Could not start OpenSSH: {e}"))?;
            let mut stdout = child.stdout.take().ok_or("Missing SSH stdout")?.take(GIT_LIMIT + 1);
            let mut stderr = child.stderr.take().ok_or("Missing SSH stderr")?.take(GIT_LIMIT + 1);
            let mut out = Vec::new();
            let mut err = Vec::new();
            let (read_out, read_err) = future::zip(
                stdout.read_to_end(&mut out),
                stderr.read_to_end(&mut err),
            ).await;
            read_out.map_err(|e| e.to_string())?;
            read_err.map_err(|e| e.to_string())?;
            if out.len() as u64 > GIT_LIMIT || err.len() as u64 > GIT_LIMIT {
                return Err("Remote Git output exceeds size limit".into());
            }
            let status = child.status().await.map_err(|e| e.to_string())?;
            if status.success() || (status.code() == Some(1) && err.is_empty() && !out.is_empty()
                && args.starts_with(&["--literal-pathspecs", "diff", "--no-index"])) {
                return String::from_utf8(out).map_err(|_| "Remote Git output is not valid UTF-8".into());
            }
            let detail = String::from_utf8_lossy(if err.is_empty() { &out } else { &err });
            let detail = detail.trim();
            if detail.is_empty() {
                Err(format!("Remote Git or SSH exited with {status}"))
            } else {
                Err(detail.to_owned())
            }
        },
        async {
            Timer::after(Duration::from_secs(90)).await;
            Err("Remote Git timed out. Refresh before retrying; the command may have completed on the remote machine.".into())
        },
    ).await
}

/// Probe Git's own marker paths on the remote filesystem, including
/// linked worktrees. No remote path is ever used as a desktop path.
pub(super) async fn git_markers(host: &str, cwd: &str, password: Option<&Arc<Secret>>) -> Result<Vec<String>, String> {
    let names = ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"];
    let script = if windows_git_path(cwd) {
        powershell(&format!("$ErrorActionPreference='Stop'; foreach ($n in @({})) {{ $p = & git.exe -C {} rev-parse --path-format=absolute --git-path $n; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; if (Test-Path -LiteralPath $p) {{ [Console]::WriteLine($n) }} }}", names.iter().map(|n| ps_quote(n)).collect::<Vec<_>>().join(","), ps_quote(cwd)))
    } else {
        let script = format!("set -e; for n in {}; do p=$(git -C {} rev-parse --path-format=absolute --git-path \"$n\"); if [ -e \"$p\" ]; then printf '%s\\n' \"$n\"; fi; done", names.join(" "), quote(cwd));
        format!("sh -c {}", quote(&script))
    };
    let (code, bytes) = probe(host, &script, password).await?;
    if code != Some(0) { return Err("Cannot read remote Git operation state".into()); }
    let raw = String::from_utf8(bytes).map_err(|_| "Invalid Git marker response")?;
    Ok(raw.lines().filter(|line| names.contains(line)).map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_uses_interactive_ssh_and_explicit_host_and_path() {
        let argv = terminal_argv("user@host", "/home/user's repo", false).unwrap();
        assert_eq!(argv.first().map(String::as_str), Some("ssh"));
        assert!(argv.iter().any(|arg| arg == "-tt"));
        assert!(argv.iter().any(|arg| arg == "StrictHostKeyChecking=yes"));
        assert!(argv.last().unwrap().contains("sh -c"));
        assert!(terminal_argv("-oProxyCommand=evil", "/repo", false).is_err());
        assert!(terminal_argv("host", "relative", false).is_err());
        assert!(terminal_argv("host", "C:\\repo", true).unwrap().last().unwrap().starts_with("powershell.exe "));
    }

    #[test]
    fn windows_git_arguments_preserve_shell_metacharacters_and_trailing_slashes() {
        assert!(windows_git_path("C:\\repo"));
        assert!(windows_git_path("D:/repo"));
        assert!(!windows_git_path("D:repo"));
        assert_eq!(windows_arg("a b"), "\"a b\"");
        assert_eq!(windows_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(windows_arg("a\\"), "\"a\\\\\"");
        assert!(git_remote_command("C:\\repo", &["commit", "-m", "a'\"; & b"]).unwrap().starts_with("powershell.exe "));
        assert!(git_remote_command("C:\\repo", &["a\0b"]).is_err());
    }

    #[test]
    fn git_arguments_are_quoted_and_never_use_a_desktop_path() {
        let script = git_script("/home/user's repo", &["commit", "-m", "a; $(echo unsafe)\nbody"]).unwrap();
        assert_eq!(
            script,
            "exec env GIT_TERMINAL_PROMPT=0 git --no-pager -C '/home/user'\\''s repo' 'commit' '-m' 'a; $(echo unsafe)\nbody'"
        );
        assert!(git_script("relative/repo", &["status"]).is_err());
        assert!(git_script("C:\\repo", &["status"]).is_err());
        assert!(git_script("/repo", &["status\0invalid"]).is_err());
    }

    #[test]
    fn alias_and_user_host_are_valid_but_options_and_shell_syntax_are_not() {
        for host in ["javiomarchi", "user@192.168.0.1", "host.example"] {
            assert!(valid_host(host));
        }
        for host in ["-oProxyCommand=x", "host;whoami", "host other", "user@@host", ""] {
            assert!(!valid_host(host));
        }
    }

    #[test]
    fn remote_paths_are_validated_on_the_remote_platform_and_quoted() {
        let raw = serde_json::json!({
            "schemaVersion": 1, "protocolVersion": 1, "packageVersion": "0.1.0",
            "platform": "linux", "node": "/usr/bin/node",
            "cli": "/home/user's bridge/dist/cli.js", "registry": "/home/user/.local/state/sessions"
        });
        let locator = parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let command = invocation(&locator, "list", None).unwrap();
        assert!(command.contains("user'\\''s bridge"));
        assert!(invocation(&locator, "attach", Some("bad;id")).is_err());
        assert!(invocation(&locator, "watch", Some("01234567-89ab-4def-8123-0123456789ab")).unwrap().contains("desktop-watch"));
        let mut windows = raw;
        windows["platform"] = "win32".into();
        windows["node"] = r"C:\Program Files\nodejs\node.exe".into();
        windows["cli"] = r"C:\Users\user\bridge\dist\cli.js".into();
        windows["registry"] = r"C:\Users\user\AppData\Local\bridge\sessions".into();
        let locator = parse(&serde_json::to_vec(&windows).unwrap()).unwrap();
        assert!(invocation(&locator, "list", None).unwrap().starts_with("powershell.exe "));
        windows["cli"] = "relative.js".into();
        assert!(parse(&serde_json::to_vec(&windows).unwrap()).is_err());
    }
}
