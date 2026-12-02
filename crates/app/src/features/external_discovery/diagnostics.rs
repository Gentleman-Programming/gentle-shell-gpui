//! Read-only installed-package diagnostics, independent of running sessions.
use std::{process::Stdio, time::Duration};

use serde::Deserialize;
use smol::{Timer, future, io::AsyncReadExt as _};

use super::{Source, installation, installer, ssh_auto};

const LIMIT: u64 = 16 * 1024;
const UNIX_SCRIPT: &str = include_str!("bridge_probe.sh");

/// Git can check shell scripts out with CRLF on a Windows desktop. The
/// remote POSIX shell must never receive a carriage return in its options.
fn normalize_unix_script(script: &str) -> String {
    script.replace("\r\n", "\n")
}

pub(super) fn unix_probe_script() -> String {
    normalize_unix_script(UNIX_SCRIPT)
}
pub(super) const WINDOWS_SCRIPT: &str = include_str!("bridge_probe.ps1");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BridgeStatus {
    Checking,
    NotFound,
    Installed {
        version: String,
        source: Option<String>,
        registered: bool,
        managed: bool,
    },
    Unverified(String),
}

impl BridgeStatus {
    pub(super) fn recommended(&self) -> bool {
        matches!(self, Self::Installed { source: Some(source), .. }
            if same_source(source, installer::DEFAULT_SOURCE))
    }

    pub(super) fn different_revision(&self) -> bool {
        matches!(self, Self::Installed { source: Some(source), .. }
            if same_repository(source, installer::DEFAULT_SOURCE)
                && !same_source(source, installer::DEFAULT_SOURCE))
    }

    pub(super) fn can_update(&self) -> bool {
        matches!(self, Self::Installed { managed: true, source: Some(_), .. }) && self.different_revision()
    }

    /// Do not overwrite an unknown, dirty or manually loaded checkout.
    /// A different repository is a separate installation, not an update.
    pub(super) fn install_conflict(&self, requested: &str) -> Option<String> {
        match self {
            Self::Checking => Some("Wait for the bridge check to finish.".into()),
            Self::Unverified(error) => Some(format!("Bridge inspection was inconclusive: {error}. Use Check bridge to retry before installing.")),
            Self::Installed { managed: false, .. } => Some("The registered bridge is in a custom or legacy location. Migrate or remove that registration manually before installing another copy.".into()),
            Self::Installed { source: None, .. } => Some("The installed revision is unknown or modified. Verify or repair the checkout before updating.".into()),
            Self::Installed { source: Some(source), .. } if !same_repository(source, requested) =>
                Some("The installed bridge belongs to another repository. Choose a revision from the same repository or migrate it manually.".into()),
            _ => None,
        }
    }

    pub(super) fn summary(&self) -> String {
        match self {
            Self::Checking => "Checking bridge installation…".into(),
            Self::NotFound => "Bridge not found in supported locations".into(),
            Self::Unverified(error) => format!("Bridge not verified · {error}"),
            Self::Installed { version, source, registered, managed } => {
                let revision = source.as_ref().and_then(|s| s.rsplit_once('@'))
                    .map_or_else(|| "revision unknown".to_owned(), |(_, sha)| sha.chars().take(8).collect());
                let state = if self.recommended() { " · Recommended revision" }
                    else if self.different_revision() { " · Different revision" } else { "" };
                let registration = if *registered { "" } else { " · Start agent to register" };
                let layout = if *managed { "" } else { " · Custom or legacy location" };
                format!("Bridge {version} · {revision}{state}{registration}{layout}")
            }
        }
    }
}

fn repository(source: &str) -> Option<&str> {
    let (repo, _) = source.rsplit_once('@')?;
    repo.strip_prefix("git:github.com/").or_else(|| repo.strip_prefix("git:git@github.com:"))
}

fn same_repository(a: &str, b: &str) -> bool {
    repository(a).zip(repository(b)).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
}

pub(super) fn same_source(a: &str, b: &str) -> bool {
    same_repository(a, b) && a.rsplit_once('@').zip(b.rsplit_once('@'))
        .is_some_and(|((_, a), (_, b))| a.eq_ignore_ascii_case(b))
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
}

#[derive(Deserialize)]
struct WindowsPackage {
    version: String,
    revision: String,
    origin: String,
    clean: bool,
    managed: bool,
}

fn valid_version(version: &str) -> bool {
    !version.is_empty() && version.len() <= 64
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
}

pub(super) fn decode(code: Option<i32>, bytes: &[u8], windows: bool, registered: bool) -> BridgeStatus {
    if code == Some(43) {
        return if registered { BridgeStatus::Unverified("Registered package is missing".into()) }
            else { BridgeStatus::NotFound };
    }
    if bytes.len() as u64 > LIMIT {
        return BridgeStatus::Unverified("Package inspection output exceeded the size limit".into());
    }
    if code != Some(0) {
        let reason = match code {
            Some(44) => "Multiple supported bridge installations were found".into(),
            Some(45) => "Bridge package root or manifest is a symbolic link or reparse point".into(),
            Some(46) => "Bridge package manifest exceeded the size limit".into(),
            Some(47) => "Bridge package manifest is invalid or belongs to another package".into(),
            Some(code) => format!("Package inspection failed (exit code {code})"),
            None => "Package inspection terminated without an exit code".into(),
        };
        return BridgeStatus::Unverified(reason);
    }
    let parsed = (|| -> Option<(String, String, String, bool, bool)> {
        if windows {
            let p: WindowsPackage = serde_json::from_slice(bytes).ok()?;
            Some((p.version, p.revision, p.origin, p.clean, p.managed))
        } else {
            let input = std::str::from_utf8(bytes).ok()?;
            let mut fields = input.splitn(5, '\n');
            let revision = fields.next()?.trim().to_owned();
            let origin = fields.next()?.trim().to_owned();
            let clean = fields.next()?.trim() == "1";
            let managed = fields.next()?.trim() == "1";
            let p: Package = serde_json::from_str(fields.next()?).ok()?;
            if p.name != "gentle-session-bridge" { return None; }
            Some((p.version, revision, origin, clean, managed))
        }
    })();
    let Some((version, revision, origin, clean, managed)) = parsed else {
        return BridgeStatus::Unverified("Invalid package metadata".into());
    };
    if !valid_version(&version) {
        return BridgeStatus::Unverified("Invalid package version".into());
    }
    let source = clean.then(|| installer::source_from_origin(&origin, &revision)).flatten();
    BridgeStatus::Installed { version, source, registered, managed }
}

pub(super) fn missing_locator(error: &str) -> bool {
    error.starts_with("Bridge not registered yet.") || error.starts_with("Remote bridge not registered.")
}

#[cfg(windows)]
pub(super) fn ps_script(root: &str) -> String {
    format!("$registeredRoot='{}'\n{WINDOWS_SCRIPT}", root.replace('\'', "''"))
}

async fn local_probe(root: &str, registered: bool) -> BridgeStatus {
    #[cfg(windows)]
    let mut native = {
        use std::os::windows::process::CommandExt as _;
        let system = std::env::var_os("SystemRoot").map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let mut command = std::process::Command::new(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
        command.creation_flags(0x08000000);
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let bytes: Vec<u8> = ps_script(root).encode_utf16().flat_map(u16::to_le_bytes).collect();
        command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &STANDARD.encode(bytes)]);
        command
    };
    #[cfg(not(windows))]
    let mut native = {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", &unix_probe_script(), "bridge-probe", root]);
        command
    };
    native.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut command = smol::process::Command::from(native);
    command.kill_on_drop(true);
    let result = future::race(async {
        let mut child = command.spawn().ok()?;
        let mut bytes = Vec::new();
        child.stdout.take()?.take(LIMIT + 1).read_to_end(&mut bytes).await.ok()?;
        if bytes.len() as u64 > LIMIT { return None; }
        Some((child.status().await.ok()?.code(), bytes))
    }, async {
        Timer::after(Duration::from_secs(15)).await;
        None
    }).await;
    match result {
        Some((code, bytes)) => decode(code, &bytes, cfg!(windows), registered),
        None => BridgeStatus::Unverified("Local inspection failed or timed out".into()),
    }
}

pub(super) async fn inspect(source: &Source) -> BridgeStatus {
    if let Some(remote) = &source.remote {
        let password = if remote.password_auth {
            let Some(password) = source.password.as_ref() else {
                return BridgeStatus::Unverified("SSH password required".into());
            };
            Some(password)
        } else { None };
        return ssh_auto::inspect_bridge(&remote.host, password).await;
    }
    let (root, registered) = match installation::resolve().await {
        Ok(locator) => {
            let Some(root) = locator.cli.parent().and_then(std::path::Path::parent).and_then(std::path::Path::to_str) else {
                return BridgeStatus::Unverified("Invalid package root".into());
            };
            (root.to_owned(), true)
        }
        Err(error) if missing_locator(&error) => (String::new(), false),
        Err(error) => return BridgeStatus::Unverified(error),
    };
    local_probe(&root, registered).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_probe_normalizes_windows_checkout_line_endings() {
        let expected = "set -eu\nroot=$1\nprintf '%s\\n' \"$root\"\n";
        let windows = expected.replace("\n", "\r\n");
        assert_eq!(normalize_unix_script(&windows), expected);
        assert_eq!(normalize_unix_script(expected), expected);
        assert!(!unix_probe_script().contains('\r'));
    }

    #[test]
    fn compares_clean_pinned_revisions_and_distinguishes_registration() {
        let sha = installer::DEFAULT_SOURCE.rsplit_once('@').unwrap().1;
        let raw = format!("{sha}\nhttps://github.com/javijec/gentle-session-bridge.git\n1\n1\n{{\"name\":\"gentle-session-bridge\",\"version\":\"0.1.0\"}}");
        let status = decode(Some(0), raw.as_bytes(), false, false);
        assert!(status.recommended());
        assert!(status.summary().contains("Start agent to register"));
        let dirty = raw.replace("\n1\n", "\n0\n");
        assert!(!decode(Some(0), dirty.as_bytes(), false, true).recommended());
        let different = raw.replace(sha, "0123456789abcdef0123456789abcdef01234567");
        assert!(decode(Some(0), different.as_bytes(), false, true).can_update());
        let custom = different.replacen("\n1\n1\n", "\n1\n0\n", 1);
        assert!(!decode(Some(0), custom.as_bytes(), false, true).can_update());
        assert!(decode(Some(0), custom.as_bytes(), false, true).install_conflict(installer::DEFAULT_SOURCE).is_some());
        assert!(decode(Some(0), dirty.as_bytes(), false, true).install_conflict(installer::DEFAULT_SOURCE).is_some());
        assert!(status.install_conflict(installer::DEFAULT_SOURCE).is_none());
        let fork = different.replace("javijec", "another");
        assert!(!decode(Some(0), fork.as_bytes(), false, true).different_revision());
        assert_eq!(decode(Some(43), b"", false, false), BridgeStatus::NotFound);
        assert!(matches!(decode(Some(43), b"", false, true), BridgeStatus::Unverified(_)));
        assert!(matches!(decode(Some(44), b"", false, false), BridgeStatus::Unverified(_)));
        for (code, expected) in [(44, "Multiple"), (45, "symbolic link"), (46, "size limit"), (47, "manifest is invalid"), (1, "exit code 1")] {
            let status = decode(Some(code), b"", false, false);
            assert!(status.install_conflict(installer::DEFAULT_SOURCE).unwrap().contains(expected));
        }

    }
}
