//! Resolve a user-owned installation locator without depending on Node on PATH.
use std::{
    io::Read as _,
    path::{Path, PathBuf},
};

use serde::Deserialize;

const MAX_BYTES: u64 = 16 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Installation {
    schema_version: u32,
    protocol_version: u32,
    package_version: String,
    platform: String,
    pub node: PathBuf,
    pub cli: PathBuf,
    pub registry: PathBuf,
}

fn parse(bytes: &[u8]) -> Result<Installation, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Bridge installation locator exceeds size limit".into());
    }
    let locator: Installation = serde_json::from_slice(bytes)
        .map_err(|_| "Invalid bridge installation locator")?;
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    if locator.schema_version != 1
        || locator.protocol_version != 1
        || locator.platform != platform
        || locator.package_version.is_empty()
        || [&locator.node, &locator.cli, &locator.registry]
            .iter()
            .any(|path| {
                !path.is_absolute()
                    || path.to_string_lossy().chars().any(char::is_control)
            })
        || !matches!(locator.cli.extension().and_then(|s| s.to_str()), Some("js" | "ts" | "mjs"))
    {
        return Err("Incompatible bridge installation locator".into());
    }
    Ok(locator)
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[cfg(unix)]
fn read_locator() -> Result<Vec<u8>, String> {
    use std::os::unix::fs::MetadataExt as _;
    let uid = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|value| value.trim().parse::<u32>().ok())
        .ok_or("Could not verify the local account")?;
    let home = dirs::home_dir().ok_or("Could not resolve the local home directory")?;
    let root = home.join(".local/state/gentle-session-bridge");
    let path = root.join("installation.json");
    let check = |path: &Path, directory: bool| -> Result<(), String> {
        let stat = std::fs::symlink_metadata(path)
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound {
                "Bridge not registered yet. Start Gentle Shell with the updated extension.".into()
            } else { e.to_string() })?;
        if stat.uid() != uid || stat.mode() & 0o077 != 0
            || (if directory { !stat.is_dir() } else { !stat.is_file() })
        {
            return Err("Unsafe bridge installation locator permissions".into());
        }
        Ok(())
    };
    check(&root, true)?;
    check(&path, false)?;
    read_bounded(&path)
}

#[cfg(windows)]
fn read_locator() -> Result<Vec<u8>, String> {
    use std::os::windows::process::CommandExt as _;
    // Resolve the registered profile by SID, matching the extension, and
    // reject reparse points or ACLs permitting unrelated accounts.
    let script = r#"
$ErrorActionPreference='Stop'
$sid=[System.Security.Principal.WindowsIdentity]::GetCurrent().User
$allowed=@($sid.Value,'S-1-5-18','S-1-5-32-544')
$root=$env:GENTLE_BRIDGE_WINDOWS_STATE_ROOT
if (-not $root) {
  $key=[Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\'+$sid.Value)
  if ($null -eq $key) { throw 'Missing account profile' }
  try { $profile=$key.GetValue('ProfileImagePath') } finally { $key.Dispose() }
  $root=[IO.Path]::Combine($profile,'AppData','Local','gentle-session-bridge')
}
if ($root -notmatch '^[A-Za-z]:[\\/]') { throw 'Invalid bridge state root' }
$file=[IO.Path]::Combine($root,'installation.json')
if (-not [IO.File]::Exists($file)) { exit 3 }
foreach ($p in @($root,$file)) {
  $attr=[IO.File]::GetAttributes($p)
  if ($attr -band [IO.FileAttributes]::ReparsePoint) { throw 'Unsafe locator reparse point' }
  if ($p -eq $root) {
    $acl=[IO.Directory]::GetAccessControl($p)
    if (-not $acl.AreAccessRulesProtected) { throw 'Unsafe locator directory ACL' }
  } else { $acl=[IO.File]::GetAccessControl($p) }
  if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $sid.Value) { throw 'Unsafe locator owner' }
  foreach ($rule in $acl.GetAccessRules($true,$true,[System.Security.Principal.SecurityIdentifier])) {
    if ($rule.AccessControlType -eq 'Allow' -and $allowed -notcontains $rule.IdentityReference.Value) { throw 'Unsafe locator ACL' }
  }
}
[Console]::OutputEncoding=[System.Text.Encoding]::UTF8
[Console]::WriteLine($file)
"#;
    let system = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let output = std::process::Command::new(
        system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    )
    .creation_flags(0x08000000)
    .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script])
    .output()
    .map_err(|e| format!("Could not verify bridge installation: {e}"))?;
    if output.status.code() == Some(3) {
        return Err("Bridge not registered yet. Start Gentle Shell with the updated extension.".into());
    }
    if !output.status.success() {
        return Err("Could not verify bridge installation locator permissions".into());
    }
    let path = String::from_utf8(output.stdout).map_err(|_| "Invalid locator path")?;
    read_bounded(Path::new(path.trim().trim_start_matches('\u{feff}')))
}

pub(super) fn resolve() -> Result<Installation, String> {
    let locator = parse(&read_locator()?)?;
    if !locator.node.is_file() || !locator.cli.is_file() {
        return Err("Bridge installation moved or was removed. Restart Gentle Shell to register it.".into());
    }
    Ok(locator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_relative_paths_incompatible_versions_and_oversized_files() {
        let root = std::env::current_dir().unwrap();
        let platform = if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" };
        let mut value = serde_json::json!({
            "schemaVersion": 1, "protocolVersion": 1, "packageVersion": "0.1.0",
            "platform": platform, "node": root.join("node"), "cli": root.join("cli.js"),
            "registry": root.join("sessions")
        });
        assert!(parse(&serde_json::to_vec(&value).unwrap()).is_ok());
        value["cli"] = serde_json::json!("relative.js");
        assert!(parse(&serde_json::to_vec(&value).unwrap()).is_err());
        value["cli"] = serde_json::json!(root.join("cli.js"));
        value["protocolVersion"] = serde_json::json!(2);
        assert!(parse(&serde_json::to_vec(&value).unwrap()).is_err());
        assert!(parse(&vec![b'x'; MAX_BYTES as usize + 1]).is_err());
    }
}
