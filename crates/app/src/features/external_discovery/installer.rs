//! Explicit, single-package installation. No implicit installs, upgrades,
//! elevated privileges or changes to unrelated packages.
use std::{process::Stdio, sync::Arc, time::Duration};

use smol::{Timer, future, io::{AsyncReadExt as _, AsyncWriteExt as _}};

use super::{Remote, askpass::Secret, ssh_auto};

#[path = "bundled_bridge.rs"]
mod bundled_bridge;
use bundled_bridge as bundled;

pub(super) const DEFAULT_SOURCE: &str = "git:github.com/javijec/gentle-session-bridge@0b3adf17f60e38d40832c4d203ae5d24afedf793";
pub(super) fn is_bundled(source: &str) -> bool { source == DEFAULT_SOURCE }
pub(super) fn bundled_unix_command() -> &'static str { bundled::UNIX_BOOTSTRAP }
pub(super) fn bundled_windows_command() -> String { bundled::windows_command() }

const LIMIT: u64 = 1024 * 1024;

pub(super) fn valid_source(source: &str) -> bool {
    // A Git commit (not a mutable tag/branch) from an explicitly chosen
    // repository. No inline tokens, URL user info or shell syntax.
    let Some(git) = source.strip_prefix("git:github.com/")
        .or_else(|| source.strip_prefix("git:git@github.com:")) else { return false; };
    let Some((repo, rev)) = git.rsplit_once('@') else { return false; };
    let Some((owner, name)) = repo.split_once('/') else { return false; };
    let clean = |part: &str| !part.is_empty() && part.len() <= 100
        && part.as_bytes()[0].is_ascii_alphanumeric()
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    clean(owner) && name == "gentle-session-bridge"
        && rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn source_from_origin(origin: &str, revision: &str) -> Option<String> {
    // Never echo or accept embedded Git credentials. Only supported canonical
    // GitHub origins for this package can be converted to a pinned source.
    let (prefix, repo) = if let Some(repo) = origin.strip_prefix("https://github.com/") {
        ("git:github.com/", repo)
    } else {
        let repo = origin
            .strip_prefix("git@github.com:")
            .or_else(|| origin.strip_prefix("ssh://git@github.com/"))?;
        ("git:git@github.com:", repo)
    };
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let source = format!("{prefix}{repo}@{revision}");
    valid_source(&source).then_some(source)
}

async fn git_read(root: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let mut native = std::process::Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        native.creation_flags(0x08000000);
    }
    native.arg("-C").arg(root).args(args)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut command = smol::process::Command::from(native);
    command.kill_on_drop(true);
    future::race(
        async {
            let mut child = command.spawn().map_err(|_| "Could not run local Git")?;
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing Git output")?.take(4097)
                .read_to_end(&mut bytes).await.map_err(|_| "Could not read Git output")?;
            if bytes.len() > 4096 {
                return Err("Local Git output exceeded the limit".into());
            }
            if !child.status().await.map_err(|_| "Could not finish local Git")?.success() {
                return Err("Could not inspect the local bridge Git checkout".into());
            }
            String::from_utf8(bytes).map(|s| s.trim().to_owned())
                .map_err(|_| "Invalid local Git output".into())
        },
        async {
            Timer::after(Duration::from_secs(10)).await;
            Err("Local Git inspection timed out".into())
        },
    ).await
}

/// Offer the exact registered checkout's revision, not a mutable branch or
/// an inferred private repository URL. Explicit installation approval remains.
pub(super) async fn suggested_source() -> Result<String, String> {
    let installation = super::installation::resolve().await?;
    let root = installation.cli.parent().and_then(std::path::Path::parent)
        .ok_or("Could not resolve the local bridge package root")?;
    if !git_read(root, &["rev-parse", "--show-prefix"]).await?.is_empty() {
        return Err("The registered bridge is not a standalone Git checkout".into());
    }
    if !git_read(root, &["status", "--porcelain", "--untracked-files=no"]).await?.is_empty() {
        return Err("The local bridge has uncommitted tracked changes. Choose a committed source explicitly.".into());
    }
    let revision = git_read(root, &["rev-parse", "HEAD"]).await?;
    let origin = git_read(root, &["config", "--get", "remote.origin.url"]).await?;
    source_from_origin(&origin, &revision).ok_or_else(|| "The local bridge has no supported credential-free GitHub origin".into())
}

// Pi discovers package manifests in agent/extensions. Windows must not run
// the package manager against the supervisor's protected npm prefix.
pub(super) fn windows_install_script(source: &str) -> String {
    debug_assert!(valid_source(source));
    format!("$source='{}'\n{}", source, include_str!("windows_bridge_install.ps1"))
}

pub(super) fn windows_ssh_install_command(source: &str) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    // UTF-8 payload keeps the remote command under cmd.exe's 8191-character
    // limit. The outer command contains no interpolated PowerShell variables.
    let encoded = STANDARD.encode(windows_install_script(source).as_bytes());
    format!("powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}'))))\"")
}

pub(super) async fn install(
    remote: Option<Remote>,
    password: Option<Arc<Secret>>,
    source: String,
) -> Result<(), String> {
    if !valid_source(&source) {
        return Err("Enter a pinned Git source for gentle-session-bridge (40-character commit SHA).".into());
    }
    let bundled_install = is_bundled(&source);
    let mut target_windows = cfg!(windows);
    let mut command = if let Some(remote) = remote {
        let password = if remote.password_auth {
            Some(password.as_ref().ok_or("Enter and save the machine password before installing.")?)
        } else { None };
        let (command, windows) = ssh_auto::install_command(&remote.host, &source, password).await?;
        target_windows = windows;
        command
    } else {
        #[cfg(windows)]
        let mut native = {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            use std::os::windows::process::CommandExt as _;
            let system = std::env::var_os("SystemRoot")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
            let mut native = std::process::Command::new(
                system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            );
            native.creation_flags(0x08000000);
            let script = if bundled_install { bundled::WINDOWS_BOOTSTRAP.to_owned() } else { windows_install_script(&source) };
            let bytes: Vec<u8> = script
                .encode_utf16().flat_map(u16::to_le_bytes).collect();
            native.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &STANDARD.encode(bytes)]);
            native
        };
        #[cfg(not(windows))]
        let mut native = {
            let mut native = if bundled_install {
                let mut native = std::process::Command::new("/bin/sh");
                native.args(["-c", bundled::UNIX_BOOTSTRAP]);
                native
            } else {
                let mut native = std::process::Command::new("gentle-shell");
                native.args(["install", &source]);
                native
            };
            native.env("GIT_TERMINAL_PROMPT", "0").env("npm_config_include", "dev");
            native
        };
        if let Some(home) = dirs::home_dir() { native.current_dir(home); }
        smol::process::Command::from(native).into()
    };
    let payload = if bundled_install { Some(bundled::payload(target_windows)?) } else { None };
    command.stdin(if payload.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    future::race(
        async {
            let mut child = command.spawn().map_err(|e| format!("Could not start package installer: {e}"))?;
            if let Some(payload) = payload {
                let mut stdin = child.stdin.take().ok_or("Missing installer input")?;
                stdin.write_all(&payload).await.map_err(|_| "Bridge upload failed")?;
                stdin.flush().await.map_err(|_| "Bridge upload failed")?;
            }
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing installer output")?.take(LIMIT + 1)
                .read_to_end(&mut bytes).await.map_err(|e| e.to_string())?;
            if bytes.len() as u64 > LIMIT {
                return Err("Installer output limit exceeded; check the package on the target.".into());
            }
            let status = child.status().await.map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(match status.code() {
                    Some(21) => "Unsupported or ambiguous Gentle Shell layout. Start a supported installation first; no fallback was run.".into(),
                    Some(22) => "Gentle Shell runtime incomplete or Node 24+ unavailable. Repair the runtime before installing the bridge.".into(),
                    Some(23) => "Conflicting, modified or legacy bridge installation. Resolve or migrate it manually; no existing package was removed.".into(),
                    Some(24) => "The selected revision is not a supported dependency-free bridge package.".into(),
                    _ => format!("Package install exited with {status}. Check the target Gentle Shell layout and runtime."),
                });
            }
            Ok(())
        },
        async {
            Timer::after(Duration::from_secs(180)).await;
            Err("Package install timed out; check the target before retrying.".into())
        },
    ).await
}

#[cfg(test)]
mod tests {
    use super::*;
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    #[test]
    fn suggests_exact_clean_checkout_origin_without_credentials() {
        assert_eq!(source_from_origin("https://github.com/owner/gentle-session-bridge.git", SHA),
            Some(format!("git:github.com/owner/gentle-session-bridge@{SHA}")));
        assert_eq!(source_from_origin("git@github.com:owner/gentle-session-bridge.git", SHA),
            Some(format!("git:git@github.com:owner/gentle-session-bridge@{SHA}")));
        assert!(source_from_origin("https://token@github.com/owner/gentle-session-bridge.git", SHA).is_none());
        assert!(source_from_origin("https://github.com/owner/gentle-session-bridge.git", "main").is_none());
    }

    #[test]
    fn windows_install_uses_git_and_never_calls_the_package_manager() {
        let script = windows_install_script(DEFAULT_SOURCE);
        assert!(script.contains("Invoke-BridgeGit fetch --depth=1"));
        assert!(script.contains("agent"));
        assert!(script.contains("extensions"));
        assert!(!script.contains("gentle-shell install"));
        assert!(!script.contains("npm install"));
        assert!(script.contains("Directory]::Move($backup,$target)"));
        // A duplicated script body previously broke both the regex and the
        // Windows SSH command length. Keep one deployment and all guards.
        assert_eq!(script.matches("Invoke-BridgeGit fetch --depth=1").count(), 1);
        assert_eq!(script.matches("exit 0").count(), 1);
        assert!(script.contains("-notmatch '^[0-9a-fA-F]{40}$'"));
        assert!(script.contains("$head -ne (Get-Content -LiteralPath $m -Raw).Trim()"));
        assert!(script.contains("status --porcelain --untracked-files=normal"));
        let longest = format!("git:git@github.com:{}/gentle-session-bridge@{SHA}", "a".repeat(100));
        assert!(valid_source(&longest));
        assert!(windows_ssh_install_command(&longest).len() < 8191);
    }

    #[test]
    fn accepts_only_pinned_bridge_git_sources() {
        assert!(valid_source(DEFAULT_SOURCE));
        assert!(valid_source(&format!("git:github.com/owner/gentle-session-bridge@{SHA}")));
        assert!(valid_source(&format!("git:git@github.com:owner/gentle-session-bridge@{SHA}")));
        for bad in ["git:github.com/owner/gentle-session-bridge@main", "https://token@github.com/repo",
            "npm:anything", "git:github.com/owner/other@0123456789abcdef0123456789abcdef01234567",
            "git:github.com/owner/gentle-session-bridge@;whoami"] {
            assert!(!valid_source(bad));
        }
    }
}
