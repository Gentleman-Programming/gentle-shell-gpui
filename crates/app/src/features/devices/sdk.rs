//! The platform tools behind the device hub: the Android SDK (emulator, adb)
//! and Xcode's `simctl`. The hub drives them; the app only finds them, puts
//! the SDK on the agents' PATH and lists AVDs the hub hasn't seen yet.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long a listed set of AVDs is reused: the list is read on every poll,
/// and listing spawns the emulator binary.
const AVDS_TTL: Duration = Duration::from_secs(60);

static AVDS: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn sdk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(dir) = std::env::var_os(key).filter(|dir| !dir.is_empty()) {
            roots.push(PathBuf::from(dir));
        }
    }
    let home = dirs::home_dir().unwrap_or_default();
    roots.push(home.join("Library").join("Android").join("sdk"));
    roots.push(home.join("Android").join("Sdk"));
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Android").join("Sdk"));
    }
    roots.push(PathBuf::from("/usr/local/share/android-sdk"));
    roots.push(PathBuf::from(
        "/opt/homebrew/share/android-commandlinetools",
    ));
    roots.dedup();
    roots
}

/// The first Android SDK folder that has adb or the emulator.
pub(crate) fn android_sdk() -> Option<PathBuf> {
    sdk_roots().into_iter().find(|dir| {
        dir.join("platform-tools").join(exe("adb")).is_file()
            || dir.join("emulator").join(exe("emulator")).is_file()
    })
}

/// The SDK's `emulator` and `platform-tools` folders, for the agents' (and
/// the hub's) PATH: Android Studio installs them (on Windows under
/// `%LOCALAPPDATA%\Android\Sdk`) without putting either on the PATH.
pub(crate) fn android_tool_dirs() -> Vec<PathBuf> {
    android_sdk()
        .map(|sdk| vec![sdk.join("emulator"), sdk.join("platform-tools")])
        .unwrap_or_default()
}

/// Every AVD `emulator -list-avds` knows; empty without the SDK. Reused for
/// [`AVDS_TTL`] unless [`forget_avds`] runs.
pub(super) fn avds() -> Vec<String> {
    let cached = AVDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, avds)) = cached.as_ref()
        && at.elapsed() < AVDS_TTL
    {
        return avds.clone();
    }
    drop(cached);
    let avds = list_avds();
    *AVDS.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), avds.clone()));
    avds
}

/// The next [`avds`] lists again (an explicit refresh, a boot).
pub(super) fn forget_avds() {
    *AVDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn list_avds() -> Vec<String> {
    query_emulator("-list-avds")
        .map(|out| gentle_core::devices::parse_avd_list(&out))
        .unwrap_or_default()
}

/// Whether the SDK's emulator can show a picture as its camera
/// (`-camera-back imagefile:<png>`), which the hub passes on every Android
/// boot. Emulators before 36 lack the mode and exit at once when given it.
/// A 36 or later counts as having it even when its help is worded in a way
/// the check doesn't read, so a working camera is never turned off.
/// `None` when there is no emulator or it didn't answer; asking it boots
/// nothing.
pub(super) fn emulator_has_image_camera() -> Option<bool> {
    let listed = query_emulator("-help-camera-back")
        .map(|out| gentle_core::devices::camera_help_lists_image(&out))?;
    if listed {
        return Some(true);
    }
    let major = query_emulator("-version")
        .and_then(|out| gentle_core::devices::emulator_major_version(&out))?;
    Some(major >= 36)
}

/// Run the SDK's emulator with one query flag and read its stdout; `None`
/// without an emulator, or when it fails to start or takes over 10 s.
fn query_emulator(flag: &str) -> Option<String> {
    let emulator = android_sdk()
        .map(|sdk| sdk.join("emulator").join(exe("emulator")))
        .filter(|path| path.is_file())
        .or_else(|| pi_rpc::find_program("emulator"))?;
    let mut child = pi_rpc::command(&emulator)
        .arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        use std::io::Read as _;
        let _ = stdout.read_to_string(&mut out);
    }
    Some(out)
}

/// Xcode's `simctl`. `xcode-select` may point at the Command Line Tools,
/// which have no simctl, so developer folders are tried directly.
pub(crate) fn simctl_path() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    // Xcode does not usually move while the app runs; resolve it once.
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(resolve_simctl).clone()
}

fn resolve_simctl() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("DEVELOPER_DIR").filter(|dir| !dir.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    roots.push(PathBuf::from("/Applications/Xcode.app/Contents/Developer"));
    // `xcode-select -p` is the last resort because it runs a process.
    if let Ok(output) = Command::new("xcode-select").arg("-p").output()
        && output.status.success()
    {
        let dir = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !dir.is_empty() {
            roots.push(PathBuf::from(dir));
        }
    }
    roots
        .into_iter()
        .map(|dir| dir.join("usr").join("bin").join("simctl"))
        .find(|path| path.is_file())
        // A PATH that already has simctl (Homebrew, a wrapper) is fine too.
        .or_else(|| pi_rpc::find_program("simctl"))
}

/// Xcode's developer folder when `xcode-select` points at the Command Line
/// Tools (which have no simctl) while Xcode is installed: tools that call
/// `xcrun simctl` (Maestro, the hub) need it as `DEVELOPER_DIR` to see the
/// simulators.
pub(crate) fn xcode_developer_dir() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let found = Command::new("xcrun")
        .args(["--find", "simctl"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if found {
        return None;
    }
    // `<Developer>/usr/bin/simctl`
    simctl_path()?
        .ancestors()
        .nth(3)
        .filter(|dir| dir.ends_with("Developer"))
        .map(PathBuf::from)
}
