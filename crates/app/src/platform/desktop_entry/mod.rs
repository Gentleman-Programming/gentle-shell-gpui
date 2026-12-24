//! Install the per-user Linux launcher without replacing unrelated files.
use std::{fs, io, path::Path};

mod transaction;
use transaction::{Commit, Update};

const ENTRY: &str = "applications/dev.gentle-shell.gpui.desktop";
/// Pre-#714 install name. An owned entry left there is migrated away; a
/// foreign file there blocks the change instead of being replaced.
const LEGACY_ENTRY: &str = "applications/gentle-shell-gpui.desktop";
const ICON: &str = "icons/hicolor/512x512/apps/gentle-shell-gpui.png";
const TEMPLATE: &str = include_str!("../../../../../packaging/linux/dev.gentle-shell.gpui.desktop");
const ICON_BYTES: &[u8] = include_bytes!("../../../../../packaging/icons/icon-512.png");
// Keep the original bundle frozen, just like launcher-v1.desktop. Ownership
// requires an exact match to a marked release, not merely a PNG with the marker.
const ICON_V1: &[u8] = include_bytes!("icon-v1.png");
const MARKER: &str = "# Gentle Shell launcher: ";

fn launcher(template: &str, exe: &Path) -> io::Result<String> {
    let path = exe
        .to_str()
        .filter(|p| exe.is_absolute() && !p.contains(['\n', '\r']));
    let path =
        path.ok_or_else(|| io::Error::other("Unsupported executable path for a desktop entry"))?;
    Ok(render_launcher(template, path, true))
}

fn render_launcher(template: &str, path: &str, wrap: bool) -> String {
    // GIO checks the executable token before expanding %% escapes. Put a literal
    // program first and let GIO expand the app path as an argument instead.
    let prefix = if wrap && path.contains(['%', '=']) {
        if path.contains('=') {
            // env would interpret even an absolute path containing '=' as an assignment.
            "/usr/bin/nice -n 0 -- "
        } else {
            "/usr/bin/env -- "
        }
    } else {
        ""
    };
    // Quote one Exec argument, then escape backslashes for the desktop-file string layer.
    let mut quoted = String::new();
    for c in path.chars() {
        if matches!(c, '"' | '\\' | '$' | '\x60') {
            quoted.push('\\');
        } else if c == '%' {
            quoted.push('%');
        }
        quoted.push(c);
    }
    format!("{MARKER}{path}\n")
        + &template.replace(
            "Exec=gentle-shell-gpui %f",
            &format!("Exec={prefix}\"{}\" %f", quoted.replace('\\', "\\\\")),
        )
}

fn marked_icon(bundle: &[u8]) -> Vec<u8> {
    // Insert a PNG tEXt ownership marker (length, type/data, CRC) before the final IEND.
    // The plain packaged image, even when identical in appearance, is not ours to remove.
    const CHUNK: &[u8] =
        b"\0\0\x001tEXtSoftware\0Gentle Shell GPUI per-user launcher icon\xd3\x81\x7b\x30";
    let (image, end) = bundle.split_at(bundle.len() - 12);
    [image, CHUNK, end].concat()
}

fn conflict(path: &Path) -> io::Error {
    io::Error::other(format!("Not changing an existing file: {}", path.display()))
}

fn existing(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => fs::read(path).map(Some),
        Ok(_) => Err(conflict(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // A dangling parent symlink is not an absent destination. Check the first
            // existing ancestor before making changes to either file.
            for parent in path.ancestors().skip(1) {
                match fs::symlink_metadata(parent) {
                    Ok(_) if fs::metadata(parent)?.is_dir() => break,
                    Ok(_) => return Err(conflict(parent)),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Read a path as `existing` does, except that on Remove a symlink is
/// classified as non-owned instead of conflicting: it is never read or
/// followed (`existing` inspects it with `symlink_metadata`, never
/// `read`), and mapping it to `None` is safe because both an absent and a
/// non-owned legacy entry mean no legacy update is prepared, so the link
/// is left untouched. Install keeps `existing`'s conflict refusal.
fn existing_legacy(path: &Path, install: bool) -> io::Result<Option<Vec<u8>>> {
    match existing(path) {
        Ok(previous) => Ok(previous),
        Err(_)
            if !install
                && fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug)]
enum Change {
    Applied,
    /// Everything was already in the requested state; nothing was written.
    Unchanged,
    PreservedUnmarked,
}

#[cfg(test)]
fn change(data: &Path, exe: Option<&Path>, install: bool) -> io::Result<Change> {
    Ok(change_report(data, exe, install)?.0)
}

/// Like `change`, but also returns the committed-with-warning message when
/// publications succeeded and only displaced-backup cleanup failed.
fn change_report(
    data: &Path,
    exe: Option<&Path>,
    install: bool,
) -> io::Result<(Change, Option<String>)> {
    change_report_with_assets(data, exe, install, TEMPLATE, ICON_BYTES, &|path: &Path| {
        fs::remove_file(path)
    })
}

#[cfg(test)]
fn change_with_assets(
    data: &Path,
    exe: Option<&Path>,
    install: bool,
    template: &str,
    bundle: &[u8],
) -> io::Result<Change> {
    Ok(
        change_report_with_assets(data, exe, install, template, bundle, &|path: &Path| {
            fs::remove_file(path)
        })?
        .0,
    )
}

fn change_report_with_assets(
    data: &Path,
    exe: Option<&Path>,
    install: bool,
    template: &str,
    bundle: &[u8],
    remove_backup: &dyn Fn(&Path) -> io::Result<()>,
) -> io::Result<(Change, Option<String>)> {
    let generated = if install {
        Some(launcher(
            template,
            exe.ok_or_else(|| io::Error::other("Missing executable path"))?,
        )?)
    } else {
        None
    };
    let entry_path = data.join(ENTRY);
    let legacy_path = data.join(LEGACY_ENTRY);
    let icon_path = data.join(ICON);
    let icon = marked_icon(bundle);
    let previous_entry = existing(&entry_path)?;
    let previous_legacy = existing_legacy(&legacy_path, install)?;
    let previous_icon = existing(&icon_path)?;

    let mut outcome = Change::Applied;
    // Ownership of the current entry depends only on the current entry: an
    // unmanaged file is either the historical unmarked render for this
    // executable (it may belong to the user: leave this entry unchanged on
    // both install and remove) or a conflict. Legacy preservation below
    // must not change this flag; it only affects what gets reported.
    let mut owned_destination = true;
    if let Some(previous) = previous_entry
        .as_deref()
        .filter(|p| !managed_entry(template, p))
    {
        if !matches_unmarked(template, exe, previous) {
            return Err(conflict(&entry_path));
        }
        outcome = Change::PreservedUnmarked;
        owned_destination = false;
    }
    // A legacy entry is ours to retire only when it is a marked render
    // (current template or the frozen v1). The unmarked render for this
    // executable gets the same preservation as at ENTRY: it may belong to
    // the user and is left in place on both operations — but that only
    // describes what was kept at the legacy path; the current entry is
    // still installed, updated, or removed according to its own ownership
    // above. Anything else is not ours: on Install it conflicts before any
    // update is applied, so no duplicate install is left behind silently.
    // On Remove it is simply left in place — a file we do not own must not
    // veto removal of the independently owned current entry and icon
    // (e.g. an unmarked legacy rendered for a since-retired executable).
    // A legacy symlink is the same non-owned case, except `existing`
    // cannot even read it as a candidate: `existing_legacy` classifies it
    // non-owned on Remove without following it, while Install still
    // refuses over it.
    let owned_legacy = match previous_legacy.as_deref() {
        None => false,
        Some(bytes) if managed_entry(template, bytes) => true,
        Some(bytes) if matches_unmarked(template, exe, bytes) => {
            outcome = Change::PreservedUnmarked;
            false
        }
        Some(_) if !install => false,
        Some(_) => return Err(conflict(&legacy_path)),
    };
    let previous_icon = previous_icon.as_deref();
    let owned_icon = match previous_icon {
        None => false,
        Some(bytes) if bytes == bundle || bytes == ICON_V1 => false,
        Some(bytes) if bytes == icon || bytes == marked_icon(ICON_V1) => true,
        Some(_) => return Err(conflict(&icon_path)),
    };

    let previous_entry = previous_entry.as_deref();
    let mut updates = Vec::new();
    if let Some(generated) = generated.as_deref() {
        if previous_icon.is_none() || (owned_icon && previous_icon != Some(icon.as_slice())) {
            updates.push(Update::prepare(&icon_path, previous_icon, Some(&icon))?);
        }
        if owned_destination && previous_entry != Some(generated.as_bytes()) {
            updates.push(Update::prepare(
                &entry_path,
                previous_entry,
                Some(generated.as_bytes()),
            )?);
        }
        if owned_legacy {
            updates.push(Update::prepare(
                &legacy_path,
                previous_legacy.as_deref(),
                None,
            )?);
        }
    } else {
        if owned_legacy {
            updates.push(Update::prepare(
                &legacy_path,
                previous_legacy.as_deref(),
                None,
            )?);
        }
        if let Some(previous) = previous_entry.filter(|_| owned_destination) {
            updates.push(Update::prepare(&entry_path, Some(previous), None)?);
        }
        if owned_icon {
            updates.push(Update::prepare(&icon_path, previous_icon, None)?);
        }
    }
    if updates.is_empty() && matches!(outcome, Change::Applied) {
        outcome = Change::Unchanged;
    }
    let warning = match transaction::apply_with_cleanup(updates, remove_backup)? {
        Commit::Clean => None,
        Commit::CommittedWithCleanupWarning(warning) => Some(warning),
    };
    Ok((outcome, warning))
}

/// What a finished change tells the user. The UI renders it in the interface
/// language; a failed launcher-cache refresh does not undo the change, so it
/// travels beside the notice and is shown as a warning.
#[cfg(target_os = "linux")]
pub struct Outcome {
    /// Locale key of the notice text.
    pub key: &'static str,
    /// Why refreshing the launcher cache failed, if it did.
    pub refresh_error: Option<String>,
    /// Why a committed change could not be fully cleaned up afterwards
    /// (displaced-backup removal), if it did. Kept apart from
    /// `refresh_error`: the UI labels that field as a database-refresh
    /// failure, which a cleanup failure is not.
    pub warning: Option<String>,
}

#[cfg(target_os = "linux")]
fn finish(change: Change, install: bool, refresh: Result<(), String>) -> Outcome {
    let key = match change {
        Change::PreservedUnmarked => "palette.desktop_entry.unmarked_kept",
        Change::Unchanged if install => "palette.desktop_entry.already_installed",
        Change::Unchanged => "palette.desktop_entry.already_removed",
        Change::Applied if install => "palette.desktop_entry.installed",
        Change::Applied => "palette.desktop_entry.removed",
    };
    Outcome {
        key,
        refresh_error: refresh.err(),
        warning: None,
    }
}

#[cfg(target_os = "linux")]
fn finish_with_warning(
    change: Change,
    install: bool,
    refresh: Result<(), String>,
    cleanup_warning: Option<String>,
) -> Outcome {
    let mut outcome = finish(change, install, refresh);
    outcome.warning = cleanup_warning;
    outcome
}

fn matches_unmarked(template: &str, exe: Option<&Path>, previous: &[u8]) -> bool {
    exe.filter(|p| p.is_absolute())
        .and_then(Path::to_str)
        .filter(|p| !p.contains(['%', '\n', '\r']))
        .map(|p| render_launcher(template, p, false))
        .is_some_and(|entry| entry.split_once('\n').unwrap().1.as_bytes() == previous)
}

fn managed_entry(template: &str, bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|content| content.lines().next())
        .and_then(|line| line.strip_prefix(MARKER))
        .is_some_and(|p| {
            [template, include_str!("launcher-v1.desktop")]
                .into_iter()
                .any(|known| {
                    launcher(known, Path::new(p)).is_ok_and(|entry| {
                        entry.as_bytes() == bytes
                            || render_launcher(known, p, false).as_bytes() == bytes
                    })
                })
        })
}

#[cfg(target_os = "linux")]
fn is_executable(path: &Path) -> bool {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn faccessat(dirfd: i32, path: *const std::ffi::c_char, mode: i32, flags: i32) -> i32;
    }
    const AT_FDCWD: i32 = -100;
    const X_OK: i32 = 1;
    const AT_EACCESS: i32 = 0x200;
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
        && CString::new(path.as_os_str().as_bytes()).is_ok_and(|path| {
            // SAFETY: path is a live, NUL-terminated C string.
            unsafe { faccessat(AT_FDCWD, path.as_ptr(), X_OK, AT_EACCESS) == 0 }
        })
}

#[cfg(target_os = "linux")]
fn lock_data(metadata: &fs::Metadata) -> io::Result<std::os::unix::net::UnixListener> {
    use std::{
        os::{
            linux::net::SocketAddrExt,
            unix::{
                fs::MetadataExt,
                net::{SocketAddr, UnixListener},
            },
        },
        thread,
        time::{Duration, Instant},
    };
    // Alias paths and different users of the same directory must contend for the
    // same name. Binding needs no directory read access and leaves no lock file.
    let name = format!(
        "gentle-shell-gpui-launcher:{}:{}",
        metadata.dev(),
        metadata.ino()
    );
    let addr = SocketAddr::from_abstract_name(name.as_bytes())?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixListener::bind_addr(&addr) {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Desktop entry changes are busy; try again",
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

#[cfg(target_os = "linux")]
pub fn run(install: bool) -> Result<Outcome, String> {
    let data = dirs::data_dir().ok_or("Cannot locate your user data directory")?;
    let exe = std::env::current_exe().ok();
    if install {
        if !exe.as_deref().is_some_and(is_executable) {
            return Err("The running executable is no longer available or executable. Restart Gentle Shell from its current installation and try again.".into());
        }
        fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    }
    let metadata = match fs::metadata(&data) {
        Err(e) if !install && e.kind() == io::ErrorKind::NotFound => {
            return Ok(finish(Change::Unchanged, false, Ok(())));
        }
        result => result.map_err(|e| e.to_string())?,
    };
    if !metadata.is_dir() {
        return Err(format!("Not a directory: {}", data.display()));
    }
    // Hold the binding across inspection, planning, publication and rollback.
    let _data_lock = lock_data(&metadata).map_err(|e| e.to_string())?;
    let (change, cleanup_warning) =
        change_report(&data, exe.as_deref(), install).map_err(|e| e.to_string())?;
    Ok(finish_with_warning(
        change,
        install,
        refresh_database(&data.join("applications")),
        cleanup_warning,
    ))
}

/// Refresh the launcher cache when `update-desktop-database` is installed.
#[cfg(target_os = "linux")]
fn refresh_database(applications: &Path) -> Result<(), String> {
    // Nothing to index, and the tool fails on a missing directory.
    if !applications.is_dir() {
        return Ok(());
    }
    match std::process::Command::new("update-desktop-database")
        .arg(applications)
        .status()
    {
        Ok(s) if !s.success() => Err(s.to_string()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
