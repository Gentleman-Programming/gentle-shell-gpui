//! Resolve a user-owned installation locator without depending on Node on PATH.
use std::path::PathBuf;

#[cfg(unix)]
use std::{io::Read as _, path::Path};

use serde::Deserialize;

const MAX_BYTES: u64 = 16 * 1024;

pub(super) const WINDOWS_LOCATOR_SCRIPT: &str = r#"
$ErrorActionPreference='Stop'
$sid=[System.Security.Principal.WindowsIdentity]::GetCurrent().User
$allowed=@($sid.Value,'S-1-5-18','S-1-5-32-544')
$root=$env:GENTLE_BRIDGE_WINDOWS_STATE_ROOT
if (-not $root) {
  $key=[Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\'+$sid.Value)
  if ($null -eq $key) { throw 'Missing account profile' }
  try { $profile=$key.GetValue('ProfileImagePath',$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) } finally { $key.Dispose() }
  if ([string]::IsNullOrWhiteSpace($profile)) { throw 'Missing profile path' }
  $drive=[IO.Path]::GetPathRoot([Environment]::SystemDirectory).TrimEnd([char]92)
  $system=[IO.Path]::GetDirectoryName([Environment]::SystemDirectory)
  $profile=$profile -replace '%SystemDrive%',$drive -replace '%SystemRoot%',$system
  if ($profile.Contains('%')) { throw 'Unsupported profile environment references' }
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
$stream=[IO.File]::Open($file,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
try {
  $buffer=New-Object byte[] 16385
  $count=0
  while ($count -lt $buffer.Length) {
    $n=$stream.Read($buffer,$count,$buffer.Length-$count)
    if ($n -eq 0) { break }
    $count+=$n
  }
  $output=[Console]::OpenStandardOutput()
  $output.Write($buffer,0,$count)
  $output.Flush()
} finally { $stream.Dispose() }
"#;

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

#[cfg(unix)]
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
async fn read_locator() -> Result<Vec<u8>, String> {
    use std::os::unix::fs::MetadataExt as _;
    let uid = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|value| value.trim().parse::<u32>().ok())
        .ok_or("Could not verify the local account")?;
    // Linux's passwd lookup matches Node's userInfo even when HOME is redirected.
    #[cfg(target_os = "linux")]
    let account_home = std::process::Command::new("/usr/bin/getent")
        .args(["passwd", &uid.to_string()])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|value| value.trim_end().split(':').nth(5).map(PathBuf::from))
        .filter(|path| path.is_absolute());
    #[cfg(not(target_os = "linux"))]
    let account_home: Option<PathBuf> = None;
    let home = account_home.or_else(dirs::home_dir)
        .ok_or("Could not resolve the local home directory")?;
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
async fn read_locator() -> Result<Vec<u8>, String> {
    use std::os::windows::process::CommandExt as _;
    // Resolve the registered profile by SID, matching the extension, and
    // reject reparse points or ACLs permitting unrelated accounts.
    let script = WINDOWS_LOCATOR_SCRIPT;
    let system = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let mut native = std::process::Command::new(
        system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    );
    native.creation_flags(0x08000000);
    let mut command = smol::process::Command::from(native);
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script])
        .kill_on_drop(true);
    let output = smol::future::race(
        async {
            command.output().await.map_err(|e| format!("Could not verify bridge installation: {e}"))
        },
        async {
            smol::Timer::after(std::time::Duration::from_secs(20)).await;
            Err("Bridge installation check timed out".into())
        },
    )
    .await?;
    if output.status.code() == Some(3) {
        return Err("Bridge not registered yet. Start Gentle Shell with the updated extension.".into());
    }
    if !output.status.success() {
        return Err("Could not verify bridge installation locator permissions".into());
    }
    Ok(output.stdout)
}

pub(super) async fn resolve() -> Result<Installation, String> {
    let locator = parse(&read_locator().await?)?;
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
