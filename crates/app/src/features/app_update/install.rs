//! Installing a release: what the running app is (macOS bundle or Windows /
//! Linux executable), the per-OS in-place replacement, and the blocking
//! download → verify → extract → swap pipeline.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::archive::{SHELL_MARKER, extract, find_payload, shell_beside};
use super::network::{download, fetch_text};
use super::release::{Asset, Release, platform_asset, verify_digest};
use super::{BINARY, Phase, Problem, SUMS, Words, fail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// macOS: the running `X.app`.
    Bundle(PathBuf),
    /// Windows and Linux: the running executable.
    Exe(PathBuf),
}

impl Target {
    /// What a relaunch opens.
    pub fn path(&self) -> &Path {
        match self {
            Target::Bundle(path) | Target::Exe(path) => path,
        }
    }
}

/// `…/X.app/Contents/MacOS/<exe>` → `…/X.app`.
pub(super) fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// `…/target/[<triple>/]{debug,release,dist}/<exe>`: a `cargo` build, not a
/// release (`<triple>` for cross builds such as the packaging scripts make).
fn in_cargo_target(exe: &Path) -> bool {
    let profile = exe.parent();
    let named =
        |p: Option<&Path>, name: &str| p.and_then(Path::file_name).is_some_and(|n| n == name);
    let is_profile = profile
        .and_then(Path::file_name)
        .is_some_and(|n| n == "debug" || n == "release" || n == "dist");
    let parent = profile.and_then(Path::parent);
    is_profile && (named(parent, "target") || named(parent.and_then(Path::parent), "target"))
}

/// What an update would replace for the app running from `exe`.
pub(super) fn install_target(exe: &Path, os: &str, words: &Words) -> Result<Target, Problem> {
    let build_dir = || Problem::with_releases(words.build_dir.clone());
    match os {
        "macos" => {
            let bundle = bundle_of(exe).ok_or_else(build_dir)?;
            if bundle
                .components()
                .any(|c| c.as_os_str() == "AppTranslocation")
            {
                return Err(Problem::new(words.translocated.clone()));
            }
            Ok(Target::Bundle(bundle))
        }
        "windows" | "linux" if in_cargo_target(exe) => Err(build_dir()),
        "windows" | "linux" => Ok(Target::Exe(exe.to_path_buf())),
        other => Err(Problem::with_releases(format!(
            "{} {other}{}",
            words.platform_unavailable, words.platform_unavailable_suffix
        ))),
    }
}

fn not_writable(dir: &Path, words: &Words) -> Problem {
    Problem::with_releases(format!(
        "{} {}. {}",
        words.not_writable,
        dir.display(),
        words.not_writable_suffix
    ))
}

/// `what` failed with `e` in `dir`: a permission or read-only refusal says
/// the folder isn't writable (with the releases link), anything else says
/// what failed and why.
fn denied(e: io::Error, dir: &Path, what: &str, words: &Words) -> Problem {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            not_writable(dir, words)
        }
        _ => Problem::new(format!("{what}: {e}")),
    }
}

pub(super) fn ensure_writable(dir: &Path, words: &Words) -> Result<(), Problem> {
    let probe = dir.join(format!(".{BINARY}-write-test-{}", std::process::id()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(_) => Err(not_writable(dir, words)),
    }
}

/// `dir/name` → `dir/.name.<tag>-<pid>`: hidden, same directory (same volume).
fn sibling(path: &Path, tag: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{tag}-{}", std::process::id()))
}

/// Move `new` next to `target` so the swap is a same-volume rename.
fn stage_beside(new: &Path, target: &Path) -> io::Result<PathBuf> {
    let staged = sibling(target, "new");
    let _ = fs::remove_dir_all(&staged);
    if fs::rename(new, &staged).is_err() {
        // Another volume: copy, keeping symlinks, modes and signatures.
        let status = pi_rpc::command("ditto").arg(new).arg(&staged).status()?;
        if !status.success() {
            let _ = fs::remove_dir_all(&staged);
            return Err(io::Error::other(format!("ditto failed ({status})")));
        }
    }
    Ok(staged)
}

/// `old` → backup, `new` → `old`. If the second rename fails the original
/// is put back, so a failed swap leaves the app as it was. The backup
/// (`.<name>.old-<pid>`) stays: agents of the server still running from it
/// keep their files, and a later server start removes it once it has been
/// untouched for an hour (`pi_rpc::remove_stale_payloads`), so it is stamped
/// now (a rename keeps the install's old time).
pub(super) fn swap_dir(old: &Path, new: &Path) -> io::Result<()> {
    let backup = sibling(old, "old");
    let _ = fs::remove_dir_all(&backup);
    fs::rename(old, &backup)?;
    if let Err(error) = fs::rename(new, old) {
        fs::rename(&backup, old)?;
        return Err(error);
    }
    let _ = fs::File::open(&backup).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    Ok(())
}

/// Linux: a same-directory copy of `new`, given `target`'s mode, renamed
/// over `target` (the running binary keeps its open inode).
pub(super) fn replace_file(target: &Path, new: &Path) -> io::Result<()> {
    let staged = sibling(target, "new");
    let result = fs::copy(new, &staged)
        .and_then(|_| fs::set_permissions(&staged, fs::metadata(target)?.permissions()))
        .and_then(|()| fs::rename(&staged, target));
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

/// `gentle-shell-gpui.exe` → `gentle-shell-gpui.exe.old`.
pub(super) fn old_exe(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Windows: a running exe can be renamed but not overwritten, so it moves to
/// `*.old` (deleted on the next start) and the new one takes its path.
pub(super) fn replace_running_exe(target: &Path, new: &Path) -> io::Result<()> {
    let old = old_exe(target);
    let _ = fs::remove_file(&old);
    fs::rename(target, &old)?;
    let moved = fs::rename(new, target).or_else(|_| fs::copy(new, target).map(drop));
    if let Err(error) = moved {
        let _ = fs::remove_file(target);
        fs::rename(&old, target)?;
        return Err(error);
    }
    Ok(())
}

/// The `gentle-shell-server` the installers put beside the app's `exe`.
pub(super) fn server_beside(exe: &Path) -> PathBuf {
    exe.with_file_name(if cfg!(windows) {
        "gentle-shell-server.exe"
    } else {
        "gentle-shell-server"
    })
}

/// Windows and Linux: the server that came with the update replaces the
/// one beside `exe` (macOS's is inside the bundle, swapped whole). An
/// archive without one leaves it as it is.
pub(super) fn replace_server(exe: &Path, payload: &Path) -> io::Result<()> {
    let (new, installed) = (server_beside(payload), server_beside(exe));
    if !new.is_file() {
        return Ok(());
    }
    if !installed.exists() {
        // Copied under a hidden name, then renamed: a copy that fails
        // leaves no partial server for the next start to run.
        let staged = sibling(&installed, "new");
        let copied = fs::copy(&new, &staged).and_then(|_| fs::rename(&staged, &installed));
        if copied.is_err() {
            let _ = fs::remove_file(&staged);
        }
        return copied;
    }
    if cfg!(windows) {
        replace_running_exe(&installed, &new)
    } else {
        replace_file(&installed, &new)
    }
}

/// Linux and Windows: where a release is unpacked, beside the program `exe`
/// (same volume, so its `shell/` moves into place with a rename). The
/// `.shell-staging-` prefix is the one `pi_rpc::remove_stale_payloads`
/// removes when a crash left such a folder behind.
fn staging_beside(exe: &Path) -> PathBuf {
    exe.with_file_name(format!(".shell-staging-{}", std::process::id()))
}

/// Linux and Windows: the release's `shell/`, beside its executable
/// `payload`, becomes `<dir>/shell-<version>`, the payload that version
/// runs, without touching the `shell/` or `shell-*` running agents use. One
/// already complete there ([`shell_complete`]) is kept; an incomplete one,
/// even with its marker, is replaced. A release
/// without `shell/` installs none; one whose `shell` is a link or a file, or
/// without its [`SHELL_MARKER`] as a regular file, fails.
fn install_shell(payload: &Path, dir: &Path, version: &str) -> io::Result<()> {
    let Some(new) = shell_beside(payload)? else {
        return Ok(());
    };
    let marker = fs::symlink_metadata(new.join(SHELL_MARKER));
    if !marker.is_ok_and(|meta| meta.is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} has no {SHELL_MARKER}", new.display()),
        ));
    }
    let installed = dir.join(format!("shell-{version}"));
    // Links are never followed: a `shell-<v>` link is refused, a marker
    // that is one doesn't make it complete.
    match fs::symlink_metadata(&installed) {
        Ok(meta) if meta.is_dir() => {
            if shell_complete(&installed) {
                return Ok(());
            }
            fs::remove_dir_all(&installed)?;
        }
        Ok(meta) if meta.is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is a link", installed.display()),
            ));
        }
        Ok(_) => fs::remove_file(&installed)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::rename(&new, &installed)
}

/// Whether the payload at `root` is one discovery runs (`pi_rpc`'s
/// `embedded::complete`): its Node (`node/bin/node`, `node\node.exe` on
/// Windows), `gentle-shell.mjs`, and its [`SHELL_MARKER`], a regular file.
fn shell_complete(root: &Path) -> bool {
    let node = if cfg!(windows) {
        root.join("node").join("node.exe")
    } else {
        root.join("node").join("bin").join("node")
    };
    let cli = ["node_modules", "gentle-pi", "bin", "gentle-shell.mjs"]
        .iter()
        .fold(root.to_path_buf(), |path, part| path.join(part));
    node.is_file()
        && cli.is_file()
        && fs::symlink_metadata(root.join(SHELL_MARKER)).is_ok_and(|meta| meta.is_file())
}

/// Unpacks `archive` (the `os` release of `version`) and installs it over
/// `target`. Linux and Windows unpack it beside the program
/// ([`staging_beside`]), macOS into `work`; that folder is removed
/// afterwards, whether the install worked or not.
fn install_archive(
    target: &Target,
    archive: &Path,
    os: &str,
    version: &str,
    work: &Path,
    words: &Words,
) -> Result<PathBuf, Problem> {
    let unpacked = match target {
        Target::Exe(exe) => staging_beside(exe),
        Target::Bundle(_) => work.join("unpacked"),
    };
    let dir = target.path().parent().unwrap_or(target.path());
    let _ = fs::remove_dir_all(&unpacked);
    let result = (|| {
        // Beside the program, a folder it can't write to says so.
        extract(archive, &unpacked, &words.extraction).map_err(|e| match target {
            Target::Exe(_) => denied(e, dir, &words.extract_failed, words),
            Target::Bundle(_) => fail(words.extract_failed.clone())(e),
        })?;
        let payload = find_payload(os, &unpacked, version, words)
            .map_err(fail(words.unexpected_archive.clone()))?;
        replace(target, &payload, version, words)?;
        Ok(target.path().to_path_buf())
    })();
    let _ = fs::remove_dir_all(&unpacked);
    result
}

/// Installs the unpacked `payload` of release `version` over `target`.
fn replace(target: &Target, payload: &Path, version: &str, words: &Words) -> Result<(), Problem> {
    let dir = target
        .path()
        .parent()
        .unwrap_or(target.path())
        .to_path_buf();
    let denied = |e: io::Error, what: &str| denied(e, &dir, what, words);
    match target {
        Target::Bundle(bundle) => {
            let staged =
                stage_beside(payload, bundle).map_err(|e| denied(e, &words.stage_failed))?;
            if let Err(e) = swap_dir(bundle, &staged) {
                let _ = fs::remove_dir_all(&staged);
                return Err(denied(e, &words.replace_failed));
            }
            // Downloads made by this app carry no quarantine, but a copied
            // bundle might; failing to strip it is harmless.
            let _ = pi_rpc::command("xattr")
                .args(["-dr", "com.apple.quarantine"])
                .arg(bundle)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            Ok(())
        }
        Target::Exe(exe) => {
            // The release's Gentle Shell first: if it can't be put in place,
            // no executable has changed yet.
            install_shell(payload, &dir, version).map_err(|e| denied(e, &words.stage_failed))?;
            let replaced = if cfg!(windows) {
                replace_running_exe(exe, payload)
            } else {
                replace_file(exe, payload)
            };
            replaced.map_err(|e| denied(e, &words.replace_failed))?;
            // The app is updated either way: an older server is replaced
            // when it connects (`pi_rpc::remote::local`), from this file.
            if let Err(error) = replace_server(exe, payload) {
                eprintln!("the update kept the previous gentle-shell-server: {error}");
            }
            Ok(())
        }
    }
}

/// `release`'s archive `asset` and its `SHA256SUMS`, or why it lacks one.
pub(super) fn archive_and_sums<'a>(
    release: &'a Release,
    asset: Option<&'a Asset>,
    words: &Words,
) -> Result<(&'a Asset, &'a Asset), Problem> {
    let asset = asset.ok_or_else(|| {
        Problem::with_releases(format!(
            "{} {} {} {}-{}.",
            words.release,
            release.version,
            words.no_download_for,
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    })?;
    let sums = release.asset(SUMS).ok_or_else(|| {
        Problem::new(format!(
            "{} {} {}",
            words.release, release.version, words.no_sums
        ))
    })?;
    Ok((asset, sums))
}

/// Blocking: download, verify, extract and swap in `release`; returns what a
/// relaunch should open.
pub(super) fn install_blocking(
    release: &Release,
    words: &Words,
    progress: &mut dyn FnMut(Phase),
) -> Result<PathBuf, Problem> {
    let exe = std::env::current_exe().map_err(fail(words.no_running_app.clone()))?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    let target = install_target(&exe, std::env::consts::OS, words)?;
    ensure_writable(target.path().parent().unwrap_or(target.path()), words)?;
    let (asset, sums) = archive_and_sums(release, platform_asset(release), words)?;
    let work = std::env::temp_dir().join(format!("{BINARY}-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(fail(words.no_download_folder.clone()))?;
    let result = (|| {
        let sums = fetch_text(&sums.url, words)?;
        let archive = work.join(&asset.name);
        let actual = download(&asset.url, &archive, asset.size, progress, words)?;
        verify_digest(&asset.name, &actual, &sums, words)?;
        progress(Phase::Installing);
        install_archive(
            &target,
            &archive,
            std::env::consts::OS,
            &release.version,
            &work,
            words,
        )
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

#[cfg(test)]
mod tests {
    use super::super::RELEASES_URL;
    use super::super::test_support::{fake_bundle, temp_dir};
    use super::*;

    #[test]
    fn finds_bundles_and_targets() {
        let words = Words::english();
        let exe = Path::new("/Applications/Gentle Shell.app/Contents/MacOS/gentle-shell-gpui");
        assert_eq!(
            bundle_of(exe).as_deref(),
            Some(Path::new("/Applications/Gentle Shell.app"))
        );
        assert_eq!(
            install_target(exe, "macos", &words),
            Ok(Target::Bundle("/Applications/Gentle Shell.app".into()))
        );
        let dev = Path::new("/src/gentle-shell-gpui/target/debug/gentle-shell-gpui");
        assert_eq!(bundle_of(dev), None);
        let problem = install_target(dev, "macos", &words).unwrap_err();
        assert!(problem.message.contains("build directory"));
        assert_eq!(problem.link.as_deref(), Some(RELEASES_URL));
        assert!(install_target(dev, "linux", &words).is_err());
        // The packaging profile, plain and cross-compiled, is a build dir too.
        for build in [
            "/src/g/target/dist/gentle-shell-gpui",
            "/src/g/target/x86_64-unknown-linux-gnu/dist/gentle-shell-gpui",
            "/src/g/target/x86_64-pc-windows-msvc/release/gentle-shell-gpui.exe",
        ] {
            assert!(
                install_target(Path::new(build), "linux", &words).is_err(),
                "{build}"
            );
        }
        assert!(bundle_of(Path::new("/x/App/Contents/MacOS/bin")).is_none());
        let translocated = Path::new(
            "/private/var/folders/x/AppTranslocation/ABC/d/Gentle Shell.app/Contents/MacOS/gentle-shell-gpui",
        );
        assert!(install_target(translocated, "macos", &words).is_err());
        let installed = Path::new("/opt/gentle/gentle-shell-gpui");
        assert_eq!(
            install_target(installed, "linux", &words),
            Ok(Target::Exe(installed.into()))
        );
    }

    #[test]
    fn swaps_bundles() {
        let dir = temp_dir("swap");
        let old = fake_bundle(&dir, "Gentle Shell.app", "old");
        // An install from long ago: the backup is stamped at the swap, so the
        // server's cleanup (which waits an hour) leaves it to the old server.
        #[cfg(unix)]
        fs::File::open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
            .unwrap();
        let new = fake_bundle(&dir.join("download"), "Gentle Shell.app", "new");
        let staged = stage_beside(&new, &old).unwrap();
        assert_eq!(staged.parent(), old.parent());
        swap_dir(&old, &staged).unwrap();
        assert_eq!(
            fs::read_to_string(old.join("Contents/MacOS").join(BINARY)).unwrap(),
            "new"
        );
        assert!(!staged.exists());
        // The previous bundle stays as its backup, for the agents the old
        // server still runs from it; the server's next start removes it.
        let backup = sibling(&old, "old");
        #[cfg(unix)]
        {
            let modified = fs::metadata(&backup).unwrap().modified().unwrap();
            let age = modified.elapsed().unwrap_or_default();
            assert!(age < std::time::Duration::from_secs(600), "{age:?}");
        }
        assert_eq!(
            fs::read_to_string(backup.join("Contents/MacOS").join(BINARY)).unwrap(),
            "old"
        );
        let backup_name = backup.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            names_in(&dir),
            [backup_name.as_str(), "Gentle Shell.app", "download"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A Linux or Windows install in `dir`: the app, its server and the
    /// `shell/` the archive or installer put there.
    fn installed_in(dir: &Path) -> PathBuf {
        let exe = dir.join(BINARY);
        fs::write(&exe, "old app").unwrap();
        fs::write(server_beside(&exe), "old server").unwrap();
        fs::create_dir_all(dir.join("shell")).unwrap();
        fs::write(dir.join("shell").join("payload.json"), "old").unwrap();
        exe
    }

    /// A release's executable in `root`, its server, and a `shell/` beside
    /// them, with its `payload.json` (written last by `build.sh`) or not.
    fn release_in(root: &Path, marker: bool) -> PathBuf {
        let new = root.join(BINARY);
        fs::create_dir_all(root.join("shell").join("node")).unwrap();
        fs::write(&new, "new app").unwrap();
        fs::write(server_beside(&new), "new server").unwrap();
        fs::write(root.join("shell").join("node").join("node"), "node").unwrap();
        if marker {
            fs::write(root.join("shell").join("payload.json"), "new").unwrap();
        }
        new
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    /// S11: the release's `shell/` lands beside the program as
    /// `shell-<release version>`, and the `shell/` running agents use is
    /// left alone; then the executables are replaced as before.
    #[test]
    fn an_update_installs_its_shell_beside_the_program() {
        let installed = temp_dir("shell-installed");
        let payload = temp_dir("shell-payload");
        let exe = installed_in(&installed);
        let new = release_in(&payload, true);
        replace(&Target::Exe(exe.clone()), &new, "2.0.0", &Words::english()).unwrap();
        let staged = installed.join("shell-2.0.0");
        assert_eq!(read(&staged.join("payload.json")), "new");
        assert_eq!(read(&staged.join("node").join("node")), "node");
        assert_eq!(read(&installed.join("shell").join("payload.json")), "old");
        assert_eq!(read(&exe), "new app");
        assert_eq!(read(&server_beside(&exe)), "new server");
        // Moved, not copied.
        assert!(!payload.join("shell").exists());
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    /// S11, S12: a `shell/` without its marker fails the update before any
    /// executable changes.
    #[test]
    fn an_incomplete_shell_fails_the_update_before_any_change() {
        let installed = temp_dir("shell-incomplete");
        let payload = temp_dir("shell-incomplete-payload");
        let exe = installed_in(&installed);
        let new = release_in(&payload, false);
        let words = Words::english();
        let problem = replace(&Target::Exe(exe.clone()), &new, "2.0.0", &words).unwrap_err();
        assert!(
            problem.message.starts_with(&words.stage_failed),
            "{}",
            problem.message
        );
        assert!(
            problem.message.contains("payload.json"),
            "{}",
            problem.message
        );
        assert_eq!(read(&exe), "old app");
        assert_eq!(read(&server_beside(&exe)), "old server");
        let server = server_beside(&exe);
        let server = server.file_name().unwrap().to_string_lossy();
        let mut expected = vec![BINARY.to_string(), server.into_owned(), "shell".into()];
        expected.sort();
        assert_eq!(names_in(&installed), expected);
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    /// A complete `shell-<version>` already there (an update retried) is
    /// kept: its Node, `gentle-shell.mjs` and marker, what discovery needs
    /// (`pi_rpc`'s `embedded::complete`). An incomplete one, even one that
    /// kept its marker, is replaced: discovery would skip it for `shell/`.
    #[test]
    fn a_complete_shell_of_that_version_is_kept() {
        let installed = temp_dir("shell-kept");
        let exe = installed_in(&installed);
        let staged = installed.join("shell-2.0.0");
        let node = if cfg!(windows) {
            staged.join("node").join("node.exe")
        } else {
            staged.join("node").join("bin").join("node")
        };
        let cli = staged.join("node_modules/gentle-pi/bin/gentle-shell.mjs");
        for file in [&node, &cli] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "kept").unwrap();
        }
        fs::write(staged.join("payload.json"), "kept").unwrap();
        let payload = temp_dir("shell-kept-payload");
        let new = release_in(&payload, true);
        replace(&Target::Exe(exe.clone()), &new, "2.0.0", &Words::english()).unwrap();
        assert_eq!(read(&staged.join("payload.json")), "kept");
        assert_eq!(read(&exe), "new app");
        // The marker kept, Node or the launcher gone: replaced.
        for lost in [&node, &cli] {
            fs::remove_file(lost).unwrap();
            fs::remove_dir_all(&payload).unwrap();
            let new = release_in(&payload, true);
            replace(&Target::Exe(exe.clone()), &new, "2.0.0", &Words::english()).unwrap();
            assert_eq!(read(&staged.join("payload.json")), "new", "{lost:?}");
            assert!(!node.exists() && !cli.exists(), "{lost:?}");
            for file in [&node, &cli] {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, "kept").unwrap();
            }
        }
        // Incomplete: what was there goes, the release's takes its place.
        fs::remove_file(staged.join("payload.json")).unwrap();
        fs::write(staged.join("partial"), "partial").unwrap();
        fs::remove_dir_all(&payload).unwrap();
        let payload = temp_dir("shell-kept-payload-2");
        let new = release_in(&payload, true);
        replace(&Target::Exe(exe.clone()), &new, "2.0.0", &Words::english()).unwrap();
        assert_eq!(read(&staged.join("payload.json")), "new");
        assert!(!staged.join("partial").exists());
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    /// A `.tar.gz` release laid out as Linux's: `gentle-shell-gpui-<v>/` with
    /// the app, its server and, when `shell` says, a `shell/` with or without
    /// its marker.
    fn release_archive(path: &Path, version: &str, shell: Option<bool>) {
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(path).unwrap(),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(gz);
        let server = server_beside(Path::new(BINARY));
        let mut files = vec![
            (BINARY.to_string(), "new app"),
            (server.to_string_lossy().into_owned(), "new server"),
        ];
        if let Some(marker) = shell {
            files.push(("shell/node/node".into(), "node"));
            if marker {
                files.push(("shell/payload.json".into(), "new"));
            }
        }
        for (name, body) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(
                &mut header,
                format!("{BINARY}-{version}/{name}"),
                body.as_bytes(),
            )
            .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }

    /// D1: a release whose `shell` is a link (here to a folder outside it
    /// holding a whole payload) installs no `shell-<v>` pointing there: the
    /// update fails before any executable changes.
    #[cfg(unix)]
    #[test]
    fn a_linked_shell_fails_the_update() {
        let words = Words::english();
        let work = temp_dir("link-work");
        let installed = temp_dir("link-installed");
        let outside = temp_dir("link-outside");
        fs::create_dir_all(outside.join("node")).unwrap();
        fs::write(outside.join(SHELL_MARKER), "outside").unwrap();
        let exe = installed_in(&installed);
        let before = installed_names(&installed);
        let archive = work.join("linked.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                fs::File::create(&archive).unwrap(),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(gz);
            for (name, body) in [(BINARY, "new app"), ("gentle-shell-server", "new server")] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                tar.append_data(
                    &mut header,
                    format!("{BINARY}-2.0.0/{name}"),
                    body.as_bytes(),
                )
                .unwrap();
            }
            let mut link = tar::Header::new_gnu();
            link.set_entry_type(tar::EntryType::Symlink);
            link.set_size(0);
            tar.append_link(&mut link, format!("{BINARY}-2.0.0/shell"), &outside)
                .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let result = install_archive(
            &Target::Exe(exe.clone()),
            &archive,
            "linux",
            "2.0.0",
            &work,
            &words,
        );
        let problem = result.unwrap_err();
        assert!(
            problem.message.starts_with(&words.stage_failed)
                && problem.message.contains("is not a folder"),
            "{}",
            problem.message
        );
        assert_eq!(read(&exe), "old app");
        assert_eq!(installed_names(&installed), before);
        assert_eq!(read(&outside.join(SHELL_MARKER)), "outside");
        for dir in [&installed, &work, &outside] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// D1: a `payload.json` that is a folder is no marker.
    #[test]
    fn a_marker_that_is_a_folder_fails_the_update() {
        let words = Words::english();
        let installed = temp_dir("marker-dir");
        let payload = temp_dir("marker-dir-payload");
        let exe = installed_in(&installed);
        let before = installed_names(&installed);
        let new = release_in(&payload, false);
        fs::create_dir_all(payload.join("shell").join(SHELL_MARKER).join("x")).unwrap();
        let problem = replace(&Target::Exe(exe.clone()), &new, "2.0.0", &words).unwrap_err();
        assert!(
            problem.message.starts_with(&words.stage_failed),
            "{}",
            problem.message
        );
        assert_eq!(read(&exe), "old app");
        assert_eq!(installed_names(&installed), before);
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    /// R3-004: a `shell-<v>` that is a link (here to a complete payload
    /// outside) is not "already complete": the update fails, and what it
    /// points at is untouched.
    #[cfg(unix)]
    #[test]
    fn a_linked_shell_of_that_version_fails_the_update() {
        let words = Words::english();
        let installed = temp_dir("linked-version");
        let outside = temp_dir("linked-version-outside");
        let payload = temp_dir("linked-version-payload");
        fs::create_dir_all(outside.join("node")).unwrap();
        fs::write(outside.join(SHELL_MARKER), "outside").unwrap();
        let exe = installed_in(&installed);
        std::os::unix::fs::symlink(&outside, installed.join("shell-2.0.0")).unwrap();
        let new = release_in(&payload, true);
        let problem = replace(&Target::Exe(exe.clone()), &new, "2.0.0", &words).unwrap_err();
        assert!(
            problem.message.starts_with(&words.stage_failed)
                && problem.message.contains("is a link"),
            "{}",
            problem.message
        );
        assert_eq!(read(&exe), "old app");
        assert_eq!(read(&outside.join(SHELL_MARKER)), "outside");
        assert!(
            fs::symlink_metadata(installed.join("shell-2.0.0"))
                .unwrap()
                .is_symlink()
        );
        // A complete one whose marker is a link is not complete: replaced.
        fs::remove_file(installed.join("shell-2.0.0")).unwrap();
        let staged = installed.join("shell-2.0.0");
        fs::create_dir_all(&staged).unwrap();
        std::os::unix::fs::symlink(outside.join(SHELL_MARKER), staged.join(SHELL_MARKER)).unwrap();
        replace(&Target::Exe(exe.clone()), &new, "2.0.0", &words).unwrap();
        assert_eq!(read(&staged.join(SHELL_MARKER)), "new");
        assert!(
            !fs::symlink_metadata(staged.join(SHELL_MARKER))
                .unwrap()
                .is_symlink()
        );
        for dir in [&installed, &outside, &payload] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// R3-001: an install folder the update can't write to is said as such,
    /// not as a failed extraction.
    #[cfg(unix)]
    #[test]
    fn a_read_only_install_folder_is_reported_as_not_writable() {
        use std::os::unix::fs::PermissionsExt as _;
        let words = Words::english();
        let work = temp_dir("read-only-work");
        let installed = temp_dir("read-only-installed");
        let exe = installed_in(&installed);
        let archive = work.join("good.tar.gz");
        release_archive(&archive, "2.0.0", Some(true));
        fs::set_permissions(&installed, fs::Permissions::from_mode(0o555)).unwrap();
        // Root writes anywhere: nothing to check then.
        let root = fs::File::create(installed.join("probe")).is_ok();
        let result = install_archive(
            &Target::Exe(exe.clone()),
            &archive,
            "linux",
            "2.0.0",
            &work,
            &words,
        );
        fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();
        if !root {
            let problem = result.unwrap_err();
            assert!(
                problem.message.starts_with(&words.not_writable),
                "{}",
                problem.message
            );
            assert_eq!(problem.link.as_deref(), Some(super::super::RELEASES_URL));
            assert_eq!(read(&exe), "old app");
        }
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&work).unwrap();
    }

    /// What is beside the program, without the `.old` a Windows update leaves.
    fn installed_names(dir: &Path) -> Vec<String> {
        names_in(dir)
            .into_iter()
            .filter(|name| !name.ends_with(".old"))
            .collect()
    }

    /// S11: a Linux or Windows release is unpacked beside the program, so
    /// its `shell/` moves into place on the same volume, and that staging
    /// folder is gone afterwards, whether the update worked or not. A
    /// release without `shell/` (older ones) updates as before.
    #[test]
    fn an_update_unpacks_beside_the_program_and_cleans_up() {
        let words = Words::english();
        let work = temp_dir("archive-work");
        let installed = temp_dir("archive-installed");
        let exe = installed_in(&installed);
        let before = installed_names(&installed);
        assert_eq!(
            staging_beside(&exe),
            installed.join(format!(".shell-staging-{}", std::process::id()))
        );
        let target = Target::Exe(exe.clone());

        let broken = work.join("broken.tar.gz");
        release_archive(&broken, "2.0.0", Some(false));
        let problem =
            install_archive(&target, &broken, "linux", "2.0.0", &work, &words).unwrap_err();
        assert!(problem.message.starts_with(&words.stage_failed));
        assert_eq!(read(&exe), "old app");
        assert_eq!(installed_names(&installed), before);

        let old = work.join("old.tar.gz");
        release_archive(&old, "1.9.0", None);
        assert_eq!(
            install_archive(&target, &old, "linux", "1.9.0", &work, &words),
            Ok(exe.clone())
        );
        assert_eq!(read(&exe), "new app");
        assert_eq!(installed_names(&installed), before);

        let good = work.join("good.tar.gz");
        release_archive(&good, "2.0.0", Some(true));
        assert_eq!(
            install_archive(&target, &good, "linux", "2.0.0", &work, &words),
            Ok(exe.clone())
        );
        assert_eq!(
            read(&installed.join("shell-2.0.0").join("payload.json")),
            "new"
        );
        let mut after = before.clone();
        after.push("shell-2.0.0".into());
        after.sort();
        assert_eq!(installed_names(&installed), after);
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn failed_swap_keeps_the_original() {
        let dir = temp_dir("swap-fail");
        let old = fake_bundle(&dir, "Gentle Shell.app", "old");
        assert!(swap_dir(&old, &dir.join("missing.app")).is_err());
        assert_eq!(
            fs::read_to_string(old.join("Contents/MacOS").join(BINARY)).unwrap(),
            "old"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_update_brings_the_server_beside_the_app() {
        let installed = temp_dir("server-installed");
        let payload = temp_dir("server-payload");
        let exe = installed.join(BINARY);
        fs::write(&exe, "old app").unwrap();
        fs::write(server_beside(&exe), "old server").unwrap();
        let new = payload.join(BINARY);
        fs::write(&new, "new app").unwrap();
        fs::write(server_beside(&new), "new server").unwrap();
        replace(&Target::Exe(exe.clone()), &new, "2.0.0", &Words::english()).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new app");
        assert_eq!(
            fs::read_to_string(server_beside(&exe)).unwrap(),
            "new server"
        );
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    #[test]
    fn an_update_brings_a_missing_server_beside_the_app() {
        let installed = temp_dir("server-missing");
        let payload = temp_dir("server-missing-payload");
        let exe = installed.join(BINARY);
        fs::write(&exe, "old app").unwrap();
        let new = payload.join(BINARY);
        fs::write(&new, "new app").unwrap();
        fs::write(server_beside(&new), "new server").unwrap();
        replace(&Target::Exe(exe.clone()), &new, "2.0.0", &Words::english()).unwrap();
        assert_eq!(
            fs::read_to_string(server_beside(&exe)).unwrap(),
            "new server"
        );
        // No staged server is left behind (Windows also keeps the replaced
        // program as `*.old`, removed on the next start).
        let staged = fs::read_dir(&installed)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect::<Vec<_>>();
        assert!(staged.is_empty(), "{staged:?}");
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    #[test]
    fn replaces_files_keeping_mode() {
        let dir = temp_dir("replace");
        let target = dir.join(BINARY);
        fs::write(&target, "old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o750)).unwrap();
        }
        let new = dir.join("new-binary");
        fs::write(&new, "new").unwrap();
        replace_file(&target, &new).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o750
            );
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_running_exe_via_old() {
        let dir = temp_dir("exe");
        let target = dir.join("gentle-shell-gpui.exe");
        fs::write(&target, "old").unwrap();
        let new = dir.join("download.exe");
        fs::write(&new, "new").unwrap();
        replace_running_exe(&target, &new).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(fs::read_to_string(old_exe(&target)).unwrap(), "old");
        assert_eq!(old_exe(&target), dir.join("gentle-shell-gpui.exe.old"));
        // A missing download leaves the original in place.
        fs::remove_file(old_exe(&target)).unwrap();
        assert!(replace_running_exe(&target, &dir.join("missing.exe")).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        fs::remove_dir_all(&dir).unwrap();
    }
}
