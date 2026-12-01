//! Explicit, single-package installation. No implicit installs, upgrades,
//! elevated privileges or changes to unrelated packages.
use std::{process::Stdio, sync::Arc, time::Duration};

use smol::{Timer, future, io::AsyncReadExt as _};

use super::{Remote, askpass::Secret, ssh_auto};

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
    fn accepts_only_pinned_bridge_git_sources() {
        assert!(valid_source(&format!("git:github.com/owner/gentle-session-bridge@{SHA}")));
        assert!(valid_source(&format!("git:git@github.com:owner/gentle-session-bridge@{SHA}")));
        for bad in ["git:github.com/owner/gentle-session-bridge@main", "https://token@github.com/repo",
            "npm:anything", "git:github.com/owner/other@0123456789abcdef0123456789abcdef01234567",
            "git:github.com/owner/gentle-session-bridge@;whoami"] {
            assert!(!valid_source(bad));
        }
    }
}
