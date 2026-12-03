import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, lstatSync } from "node:fs";
import { join, win32 } from "node:path";

export type HostPlatform = "linux" | "darwin" | "win32";
export type LocalTransport = "unix" | "pipe";
export function hostPlatform(): HostPlatform {
  const platform = process.platform;
  if (platform !== "linux" && platform !== "darwin" && platform !== "win32") throw new Error("Unsupported host platform");
  return platform;
}
export function localTransport(): LocalTransport { return hostPlatform() === "win32" ? "pipe" : "unix"; }
let windowsProfileStateRoot: string | undefined;
/** Shared per-user location, independent of a launcher's redirected LOCALAPPDATA. */
export function windowsStateRoot(): string {
  const override = process.env.GENTLE_BRIDGE_WINDOWS_STATE_ROOT;
  if (override !== undefined) {
    if (!win32.isAbsolute(override)) throw new Error("GENTLE_BRIDGE_WINDOWS_STATE_ROOT must be absolute");
    return win32.normalize(override);
  }
  if (windowsProfileStateRoot !== undefined) return windowsProfileStateRoot;
  // Resolve the actual account's profile by SID, without consulting HOME,
  // USERPROFILE, LOCALAPPDATA or shell known-folder resolution. Launchers may
  // redirect all of those. Read the registry only; do not modify it.
  const profile = powershell(`
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\' + $sid)
    if ($null -eq $key) { throw 'Windows account profile is not registered' }
    try {
      $raw = $key.GetValue('ProfileImagePath', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally { $key.Dispose() }
    if ([string]::IsNullOrWhiteSpace($raw)) { throw 'Windows profile path is missing' }
    $systemDrive = [System.IO.Path]::GetPathRoot([System.Environment]::SystemDirectory).TrimEnd([char]92)
    $systemRoot = [System.IO.Path]::GetDirectoryName([System.Environment]::SystemDirectory)
    $profile = $raw -replace '%SystemDrive%', $systemDrive -replace '%SystemRoot%', $systemRoot
    if ($profile.Contains('%')) { throw 'Windows profile path contains unsupported environment references' }
    if (-not [System.IO.Directory]::Exists($profile)) { throw 'Windows account profile directory does not exist' }
    [Console]::WriteLine($profile)
  `);
  if (!/^[A-Za-z]:[\\/]/.test(profile) || !win32.isAbsolute(profile)) throw new Error("Cannot resolve the registered Windows user profile");
  return windowsProfileStateRoot = win32.join(profile, "AppData", "Local", "gentle-session-bridge");
}
export function psQuote(value: string): string {
  if (/[\x00-\x1f\x7f]/.test(value)) throw new Error("Invalid PowerShell argument");
  return "'" + value.replace(/'/g, "''") + "'";
}
function powershell(script: string): string {
  const systemRoot = process.env.SystemRoot ?? "C:\\Windows";
  // Keep diagnostics plain UTF-8 and avoid printing the encoded script on failure.
  const wrapped = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; " +
    "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; try { " + script +
    " } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }";
  try {
    return execFileSync(join(systemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe"),
      ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand",
        Buffer.from(wrapped, "utf16le").toString("base64")],
      { encoding: "utf8", windowsHide: true, timeout: 15000, maxBuffer: 65536, stdio: ["ignore", "pipe", "pipe"] }).trim();
  } catch (error) {
    const failure = error as { stderr?: string; status?: number; code?: string };
    const detail = typeof failure.stderr === "string" ? failure.stderr.trim().slice(0, 2048) : "";
    throw new Error("Windows security/process check failed: " + (detail || failure.code || String(failure.status ?? "unknown error")));
  }
}

/** Fail closed if the file or directory can be accessed by an unrelated Windows user. */
export function assertWindowsPrivate(path: string, createDirectory = false): void {
  const script = `
    $p = ${psQuote(path)}
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
    $allowed = @($sid.Value, 'S-1-5-18', 'S-1-5-32-544')
    # Inspect the existing entry before attempting creation. Only absence permits
    # creation; access errors and existing files/reparse points must fail closed.
    $attributes = $null
    try { $attributes = [System.IO.File]::GetAttributes($p) }
    catch [System.IO.FileNotFoundException] { }
    catch [System.IO.DirectoryNotFoundException] { }
    if ($null -ne $attributes) {
      if ($attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw 'Unsafe reparse point' }
      if (${createDirectory ? "$true" : "$false"} -and -not ($attributes -band [System.IO.FileAttributes]::Directory)) { throw 'Expected a directory' }
    }
    if (${createDirectory ? "$true" : "$false"} -and $null -eq $attributes) {
      $security = [System.Security.AccessControl.DirectorySecurity]::new()
      $security.SetOwner($sid)
      $security.SetAccessRuleProtection($true, $false)
      foreach ($id in $allowed) {
        $identity = [System.Security.Principal.SecurityIdentifier]::new($id)
        $rule = [System.Security.AccessControl.FileSystemAccessRule]::new($identity, [System.Security.AccessControl.FileSystemRights]::FullControl, ([System.Security.AccessControl.InheritanceFlags]::ContainerInherit -bor [System.Security.AccessControl.InheritanceFlags]::ObjectInherit), [System.Security.AccessControl.PropagationFlags]::None, [System.Security.AccessControl.AccessControlType]::Allow)
        $security.AddAccessRule($rule)
      }
      [void][System.IO.Directory]::CreateDirectory($p, $security)
    }
    # Windows PowerShell 5.1 uses .NET Framework. Avoid Get-Acl/Get-Item
    # and module autoloading (including incompatible inherited PSModulePath).
    $attributes = [System.IO.File]::GetAttributes($p)
    if ($attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw 'Unsafe reparse point' }
    $isDirectory = ($attributes -band [System.IO.FileAttributes]::Directory) -ne 0
    if (${createDirectory ? "$true" : "$false"} -and -not $isDirectory) { throw 'Expected a directory' }
    $sections = [System.Security.AccessControl.AccessControlSections]::Owner -bor [System.Security.AccessControl.AccessControlSections]::Access
    if ($isDirectory) { $acl = [System.IO.Directory]::GetAccessControl($p, $sections) }
    else { $acl = [System.IO.File]::GetAccessControl($p, $sections) }
    if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $sid.Value) { throw 'Unexpected owner' }
    if (${createDirectory ? "$true" : "$false"} -and -not $acl.AreAccessRulesProtected) { throw 'Directory ACL must not inherit' }
    foreach ($rule in $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])) {
      if ($rule.AccessControlType -eq 'Allow' -and $allowed -notcontains $rule.IdentityReference.Value) { throw 'Unsafe Windows ACL' }
    }
  `;
  powershell(script);
}
export function ensurePrivateDirectory(path: string): void {
  if (process.platform === "win32") { assertWindowsPrivate(path, true); return; }
  mkdirSync(path, { recursive: true, mode: 0o700 });
  const stat = lstatSync(path);
  if (!stat.isDirectory() || stat.uid !== process.getuid?.() || (stat.mode & 0o077) !== 0) {
    throw new Error("Session registry must be a private directory owned by the current user");
  }
}
export function otherProcessInfo(pid: number): { identity: string; state: "running" | "suspended" } | null {
  if (process.platform === "win32") {
    const result = powershell(`
      try { $p = [System.Diagnostics.Process]::GetProcessById(${pid}) }
      catch [System.ArgumentException] { 'missing'; exit 0 }
      $ticks = $p.StartTime.ToUniversalTime().Ticks
      $threads = @($p.Threads)
      $stopped = $threads.Count -gt 0
      foreach ($t in $threads) {
        try {
          if ($t.ThreadState -ne 'Wait' -or $t.WaitReason -ne 'Suspended') { $stopped = $false; break }
        } catch { $stopped = $false; break }
      }
      if ($stopped) { "win32:$ticks suspended" } else { "win32:$ticks running" }
    `);
    if (result === "missing") return null;
    const match = /^(win32:\d+) (running|suspended)$/.exec(result);
    if (!match) throw new Error("Invalid Windows process identity");
    return { identity: match[1]!, state: match[2] as "running" | "suspended" };
  }
  if (process.platform !== "darwin") throw new Error("Unsupported process identity platform");
  let row: string;
  try {
    row = execFileSync("/bin/ps", ["-p", String(pid), "-o", "stat=", "-o", "lstart="],
      { encoding: "utf8", env: { ...process.env, LC_ALL: "C", TZ: "UTC" }, timeout: 5000 }).trim();
  } catch (error) {
    try { process.kill(pid, 0); }
    catch (probe) { if ((probe as NodeJS.ErrnoException).code === "ESRCH") return null; }
    throw error;
  }
  const match = /^(\S+)\s+(.+)$/.exec(row);
  if (!match) throw new Error("Invalid macOS process status");
  const status = match[1]!;
  if (status.startsWith("Z")) return null;
  const boot = execFileSync("/usr/sbin/sysctl", ["-n", "kern.bootsessionuuid"], { encoding: "utf8", timeout: 5000 }).trim();
  if (!/^[0-9a-f-]{36}$/i.test(boot)) throw new Error("Invalid macOS boot session");
  return { identity: "darwin:" + createHash("sha256").update(boot + ":" + match[2]).digest("hex"), state: status.startsWith("T") ? "suspended" : "running" };
}
