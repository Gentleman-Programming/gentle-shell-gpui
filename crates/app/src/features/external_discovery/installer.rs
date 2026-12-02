//! Explicit, single-package installation. No implicit installs, upgrades,
//! elevated privileges or changes to unrelated packages.
use std::{process::Stdio, sync::Arc, time::Duration};

use smol::{Timer, future, io::AsyncReadExt as _};

use super::{Remote, askpass::Secret, ssh_auto};

pub(super) const DEFAULT_SOURCE: &str = "git:github.com/javijec/gentle-session-bridge@0bb72a7627b641d610edce89d5548b31b3a85a6d";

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

fn source_from_origin(origin: &str, revision: &str) -> Option<String> {
    // Never echo or accept embedded Git credentials. Only supported canonical
    // GitHub origins for this package can be converted to a pinned source.
    let (prefix, repo) = if let Some(repo) = origin.strip_prefix("https://github.com/") {
        ("git:github.com/", repo)
    } else if let Some(repo) = origin.strip_prefix("git@github.com:")
        .or_else(|| origin.strip_prefix("ssh://git@github.com/")) {
        ("git:git@github.com:", repo)
    } else {
        return None;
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

pub(super) async fn install(
    remote: Option<Remote>,
    password: Option<Arc<Secret>>,
    source: String,
) -> Result<(), String> {
    if !valid_source(&source) {
        return Err("Enter a pinned Git source for gentle-session-bridge (40-character commit SHA).".into());
    }
    let mut command = if let Some(remote) = remote {
        let password = if remote.password_auth {
            Some(password.as_ref().ok_or("Enter and save the machine password before installing.")?)
        } else { None };
        ssh_auto::install_command(&remote.host, &source, password).await?
    } else {
        let mut native = std::process::Command::new(if cfg!(windows) { "cmd.exe" } else { "gentle-shell" });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            native.creation_flags(0x08000000);
            native.args(["/d", "/c", "gentle-shell", "install", &source]);
        }
        #[cfg(not(windows))]
        native.args(["install", &source]);
        native.env("GIT_TERMINAL_PROMPT", "0").env("npm_config_include", "dev");
        if let Some(home) = dirs::home_dir() { native.current_dir(home); }
        smol::process::Command::from(native).into()
    };
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    future::race(
        async {
            let mut child = command.spawn().map_err(|e| format!("Could not start package installer: {e}"))?;
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing installer output")?.take(LIMIT + 1)
                .read_to_end(&mut bytes).await.map_err(|e| e.to_string())?;
            if bytes.len() as u64 > LIMIT {
                return Err("Installer output limit exceeded; check the package on the target.".into());
            }
            let status = child.status().await.map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("Package install exited with {status}. Check Gentle Shell, Git access and npm on the target."));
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
