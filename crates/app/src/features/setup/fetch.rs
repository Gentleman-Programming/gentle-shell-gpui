//! Downloads the engine installs into the app's own toolchain folder: Node.js
//! from nodejs.org, the Engram and Maestro releases from GitHub and a Java
//! runtime from Adoptium, each verified against the checksums its release
//! publishes.

use std::fs;
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{Log, MIN_NODE, Words, capture, parse_version, prefix_bin, toolchain_dir};
use crate::features::app_update::{expected_digest, extract_tar_gz, extract_tar_xz, extract_zip};
use crate::platform::move_exclusive;

const USER_AGENT: &str = concat!("gentle-shell-gpui/", env!("CARGO_PKG_VERSION"));
const NODE_DIST: &str = "https://nodejs.org/dist";
const ENGRAM_LATEST: &str =
    "https://api.github.com/repos/Gentleman-Programming/engram/releases/latest";
const MAESTRO_LATEST: &str = "https://api.github.com/repos/mobile-dev-inc/maestro/releases/latest";
const ADOPTIUM_LATEST: &str = "https://api.adoptium.net/v3/assets/latest";
/// The Java Maestro runs on: Temurin's LTS JRE (Maestro needs 17 or newer).
const JAVA_FEATURE: u32 = 21;
/// merman's CLI draws Mermaid diagrams. Pinned: a diagram looks the same
/// until the app moves to a newer one on purpose.
const MERMAN_VERSION: &str = "0.10.0";
const MERMAN_RELEASES: &str = "https://github.com/Latias94/merman/releases/download";

/// Where the diagram renderer comes from, as the Docs screen names it.
pub fn diagram_renderer_source() -> String {
    let repo = MERMAN_RELEASES
        .trim_start_matches("https://")
        .trim_end_matches("/releases/download");
    format!("merman {MERMAN_VERSION} from {repo}")
}

// ── Pure helpers ───────────────────────────────────────────────────────────

/// The newest Node 22 LTS in nodejs.org's `index.json` that meets the minimum.
pub fn pick_node22(index: &Value) -> Option<String> {
    index
        .as_array()?
        .iter()
        .filter(|e| e["lts"].is_string() || e["lts"] == true)
        .filter_map(|e| e["version"].as_str())
        .filter(|v| v.starts_with("v22."))
        .filter_map(|v| Some((parse_version(v)?, v)))
        .filter(|(parsed, _)| *parsed >= MIN_NODE)
        .max_by_key(|(parsed, _)| *parsed)
        .map(|(_, v)| v.to_string())
}

/// nodejs.org's archive for `(os, arch)` as `std::env::consts` names them.
pub fn node_asset(version: &str, os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win",
        _ => return None,
    };
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let ext = if os == "win" { "zip" } else { "tar.gz" };
    Some(format!("node-{version}-{os}-{arch}.{ext}"))
}

/// Engram's release archive (GoReleaser names) for `(os, arch)`.
pub fn engram_asset(version: &str, os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return None,
    };
    let ext = if os == "windows" { "zip" } else { "tar.gz" };
    Some(format!("engram_{version}_{os}_{arch}.{ext}"))
}

/// A GitHub release: its version (tag without `v`) and `(name, url)` assets.
pub struct Release {
    pub version: String,
    pub assets: Vec<(String, String)>,
}

pub fn parse_release(json: &str) -> Option<Release> {
    let value: Value = serde_json::from_str(json).ok()?;
    let tag = value["tag_name"].as_str()?;
    let assets = value["assets"]
        .as_array()?
        .iter()
        .filter_map(|a| {
            Some((
                a["name"].as_str()?.to_string(),
                a["browser_download_url"].as_str()?.to_string(),
            ))
        })
        .collect();
    Some(Release {
        version: tag.strip_prefix('v').unwrap_or(tag).to_string(),
        assets,
    })
}

/// Adoptium's query for the latest Temurin JRE on `(os, arch)` as
/// `std::env::consts` names them.
pub fn java_runtime_query(os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "macos" => "mac",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match arch {
        "aarch64" => "aarch64",
        "x86_64" => "x64",
        _ => return None,
    };
    Some(format!(
        "{ADOPTIUM_LATEST}/{JAVA_FEATURE}/hotspot?os={os}&architecture={arch}&image_type=jre&vendor=eclipse"
    ))
}

/// One download with its published sha256.
#[derive(Debug, PartialEq)]
pub struct Package {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

/// The package of Adoptium's first answer.
pub fn parse_java_runtime(json: &str) -> Option<Package> {
    let value: Value = serde_json::from_str(json).ok()?;
    let package = &value.as_array()?.first()?["binary"]["package"];
    Some(Package {
        name: package["name"].as_str()?.to_string(),
        url: package["link"].as_str()?.to_string(),
        sha256: package["checksum"].as_str()?.to_lowercase(),
    })
}

// ── HTTP ───────────────────────────────────────────────────────────────────

fn agent(download: bool) -> ureq::Agent {
    let config = crate::shared::http::config().http_status_as_error(false);
    let config = if download {
        config
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(60)))
    } else {
        config.timeout_global(Some(Duration::from_secs(30)))
    };
    config.build().into()
}

/// `from` > 0 asks for the rest of the file from that byte (HTTP Range).
fn get(
    agent: &ureq::Agent,
    url: &str,
    github_api: bool,
    from: u64,
    words: &Words,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut request = agent.get(url).header("User-Agent", USER_AGENT);
    if from > 0 {
        request = request.header("Range", format!("bytes={from}-"));
    }
    if github_api {
        request = request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
    }
    let response = request
        .call()
        .map_err(|e| format!("{} {}: {e}", words.error_reach, host(url)))?;
    match response.status().as_u16() {
        200..=299 => Ok(response),
        403 | 429 if github_api => Err(words.error_rate_limit.clone()),
        status => Err(format!(
            "{} {} HTTP {status} {} {url}",
            host(url),
            words.error_answered_http,
            words.error_http_for
        )),
    }
}

fn host(url: &str) -> &str {
    url.split("//")
        .nth(1)
        .and_then(|r| r.split('/').next())
        .unwrap_or(url)
}

fn get_text(url: &str, github_api: bool, words: &Words) -> Result<String, String> {
    get(&agent(false), url, github_api, 0, words)?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("{} {url}: {e}", words.error_read))
}

/// Stalls in a row (no new bytes between them) before a download gives up.
const DOWNLOAD_ATTEMPTS: u32 = 5;

/// Stream `url` into `dest`, hashing on the way; returns the sha256 hex.
/// A stalled or dropped connection resumes from the last byte received
/// (HTTP Range), so a slow link doesn't lose a big download to one stall.
pub(super) fn download(url: &str, dest: &Path, log: &Log, words: &Words) -> Result<String, String> {
    use sha2::{Digest as _, Sha256};
    let agent = agent(true);
    let mut file =
        fs::File::create(dest).map_err(|e| format!("{} {e}", words.download_create_file))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let (mut done, mut step, mut total) = (0u64, 0u64, None::<u64>);
    let mut stalls = 0;
    loop {
        let before = done;
        let attempt = (|| -> Result<(), String> {
            let mut response = get(&agent, url, false, done, words)?;
            if done > 0 && response.status().as_u16() != 206 {
                // The server ignored the range and sent the whole file again.
                file.set_len(0)
                    .and_then(|()| file.rewind())
                    .map_err(|e| format!("{} {e}", words.download_restart))?;
                (hasher, done, step) = (Sha256::new(), 0, 0);
            }
            if done == 0 {
                total = response.body().content_length().filter(|t| *t > 0);
            }
            let mut reader = response.body_mut().as_reader();
            loop {
                let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Ok(());
                }
                done += n as u64;
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])
                    .map_err(|e| format!("{} {e}", words.download_write))?;
                if let Some(total) = total {
                    let now = done * 20 / total;
                    if now > step {
                        step = now;
                        log(format!(
                            "  {}% {} {:.1} MB",
                            now * 5,
                            words.download_of,
                            total as f64 / 1_048_576.
                        ));
                    }
                }
            }
        })();
        let error = match attempt {
            Ok(()) if total.is_none_or(|t| done >= t) => break,
            Ok(()) => words.download_closed_early.clone(),
            Err(e)
                if e.starts_with(&words.download_write)
                    || e.starts_with(&words.download_restart) =>
            {
                return Err(e);
            }
            Err(e) => e,
        };
        stalls = if done > before { 1 } else { stalls + 1 };
        if stalls >= DOWNLOAD_ATTEMPTS {
            return Err(format!("{} {error}", words.download_interrupted));
        }
        log(format!(
            "  {} {:.1} MB{}",
            words.download_dropped_at,
            done as f64 / 1_048_576.,
            words.download_resuming
        ));
    }
    file.sync_all()
        .map_err(|e| format!("{} {e}", words.download_write))?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Refuse anything but an exact match with the published digest.
fn verify(name: &str, actual: &str, sums: &str, words: &Words) -> Result<(), String> {
    match expected_digest(sums, name) {
        Some(expected) if expected == actual => Ok(()),
        Some(_) => Err(format!("{name} {}", words.error_checksum)),
        None => Err(format!(
            "{} {name}{}",
            words.error_no_checksum_prefix, words.error_no_checksum_suffix
        )),
    }
}

fn extract(archive: &Path, dest: &Path, words: &Words) -> Result<(), String> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    let result = if name.ends_with(".zip") {
        extract_zip(archive, dest, &words.extraction)
    } else if name.ends_with(".tar.xz") {
        extract_tar_xz(archive, dest, &words.extraction)
    } else {
        extract_tar_gz(archive, dest)
    };
    result.map_err(|e| format!("{} {name}: {e}", words.error_unpack))
}

/// A scratch folder inside the toolchain dir (same volume as the target).
pub(super) struct Staging(pub(super) PathBuf);

impl Staging {
    pub(super) fn new(toolchain: &Path, tag: &str, words: &Words) -> Result<Self, String> {
        let dir = toolchain.join(format!(".{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("{} {}: {e}", words.error_create, dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ── Node.js ────────────────────────────────────────────────────────────────

/// The latest Node 22 LTS into `<toolchain>/node`, verified against the
/// release's `SHASUMS256.txt`. Never touches a system Node.
pub fn install_node(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    log(words.node_looking_up.clone());
    let index: Value =
        serde_json::from_str(&get_text(&format!("{NODE_DIST}/index.json"), false, words)?)
            .map_err(|e| format!("{} {e}", words.node_index_unreadable))?;
    let version = pick_node22(&index).ok_or_else(|| words.node_no_release.clone())?;
    let asset = node_asset(&version, std::env::consts::OS, std::env::consts::ARCH)
        .ok_or_else(|| words.node_no_build.clone())?;
    let target = toolchain.join("node");
    let node =
        prefix_bin(&target, cfg!(windows)).join(if cfg!(windows) { "node.exe" } else { "node" });
    if capture(&node, &["--version"]).is_some_and(|(ok, out)| ok && out.trim() == version) {
        log(format!(
            "Node.js {version} {} {}.",
            words.node_already_installed,
            target.display()
        ));
        return Ok(());
    }
    let sums = get_text(
        &format!("{NODE_DIST}/{version}/SHASUMS256.txt"),
        false,
        words,
    )?;
    let staging = Staging::new(&toolchain, "node-download", words)?;
    let archive = staging.0.join(&asset);
    log(format!("{} {asset}…", words.download_downloading));
    let digest = download(
        &format!("{NODE_DIST}/{version}/{asset}"),
        &archive,
        log,
        words,
    )?;
    verify(&asset, &digest, &sums, words)?;
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let root = unpacked.join(
        asset
            .strip_suffix(".tar.gz")
            .or_else(|| asset.strip_suffix(".zip"))
            .unwrap_or(&asset),
    );
    if !root.is_dir() {
        return Err(format!("{asset} {}", words.error_layout));
    }
    if target.exists() {
        fs::remove_dir_all(&target).map_err(|e| {
            format!(
                "{} {} ({e}). {}",
                words.node_cant_replace,
                target.display(),
                words.error_close_and_retry
            )
        })?;
    }
    fs::rename(&root, &target)
        .map_err(|e| format!("{} {}: {e}", words.node_cant_move, target.display()))?;
    log(format!(
        "Node.js {version} {} {}.",
        words.installed_in,
        target.display()
    ));
    Ok(())
}

// ── Engram ─────────────────────────────────────────────────────────────────

/// The latest Engram release's version (`3.7.2`), from GitHub.
pub fn engram_latest() -> Result<String, String> {
    let words = Words::english();
    parse_release(&get_text(ENGRAM_LATEST, true, &words)?)
        .map(|release| release.version)
        .ok_or_else(|| words.engram_github_unreadable.clone())
}

/// The latest Engram release binary into `<toolchain>/bin`, verified when
/// the release publishes checksums.
pub fn install_engram_release(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    install_engram_into(&toolchain.join("bin"), log, words, || {
        download_engram(std::env::consts::OS, std::env::consts::ARCH, log, words)
    })
}

fn install_engram_into(
    bin: &Path,
    log: &Log,
    words: &Words,
    download: impl FnOnce() -> Result<(Staging, PathBuf, String), String>,
) -> Result<(), String> {
    let exe = if cfg!(windows) {
        "engram.exe"
    } else {
        "engram"
    };
    let target = bin.join(exe);
    fs::create_dir_all(bin)
        .map_err(|e| format!("{} {}: {e}", words.error_create, bin.display()))?;
    let install_error = |e| format!("{} {}: {e}", words.error_install, target.display());
    let lock_vacant_target = || -> io::Result<fs::File> {
        let lock = lock_binary(&target)?;
        #[cfg(windows)]
        recover_binary(bin, &target)?;
        match fs::symlink_metadata(&target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(lock),
            Err(e) => Err(e),
            Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        }
    };

    // Recover interrupted installs even offline, but never lock across a download.
    drop(lock_vacant_target().map_err(install_error)?);
    let (_staging, found, version) = download()?;
    let scratch = Staging(binary_staging(bin).map_err(install_error)?);
    let staged = scratch.0.join("next");
    fs::File::create_new(&staged)
        .and_then(|output| copy_executable(&found, output))
        .map_err(install_error)?;
    {
        let _lock = lock_vacant_target().map_err(install_error)?;
        // Even a writer outside our lock must not lose a newly created entry.
        let result = move_exclusive(&staged, &target);
        #[cfg(unix)]
        let result = result.or_else(|error| publish_after_move_error(&staged, &target, error));
        result.map_err(install_error)?;
    }
    log(format!(
        "Engram {version} {} {}.",
        words.installed_in,
        bin.display()
    ));
    Ok(())
}

#[cfg(unix)]
fn publish_after_move_error(staged: &Path, target: &Path, error: io::Error) -> io::Result<()> {
    match error.raw_os_error() {
        // Older kernels or filesystems may lack exclusive rename. Linking also
        // requires a vacant target; dropping the scratch removes the staged name.
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP) => fs::hard_link(staged, target),
        _ => Err(error),
    }
}

pub(super) fn engram_download_staging(toolchain: &Path, words: &Words) -> Result<Staging, String> {
    fs::create_dir_all(toolchain)
        .and_then(|()| binary_staging(toolchain))
        .map(Staging)
        .map_err(|e| format!("{} {}: {e}", words.error_create, toolchain.display()))
}

/// The latest Engram release built for `os` and `arch`, downloaded,
/// verified when the release publishes checksums, and unpacked: its binary
/// (inside the returned staging folder) and version.
pub fn download_engram(
    os: &str,
    arch: &str,
    log: &Log,
    words: &Words,
) -> Result<(Staging, PathBuf, String), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    log(words.engram_looking_up.clone());
    let release = parse_release(&get_text(ENGRAM_LATEST, true, words)?)
        .ok_or_else(|| words.engram_github_unreadable.clone())?;
    let name =
        engram_asset(&release.version, os, arch).ok_or_else(|| words.engram_no_build.clone())?;
    let url = release
        .assets
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, u)| u.clone())
        .ok_or_else(|| format!("Engram {} {} {name}.", release.version, words.has_no))?;
    let sums_url = release
        .assets
        .iter()
        .find(|(n, _)| n.ends_with("checksums.txt"))
        .map(|(_, u)| u.clone());
    let staging = engram_download_staging(&toolchain, words)?;
    let archive = staging.0.join(&name);
    log(format!("{} {name}…", words.download_downloading));
    let digest = download(&url, &archive, log, words)?;
    match sums_url {
        Some(sums_url) => {
            verify(&name, &digest, &get_text(&sums_url, false, words)?, words)?;
            log(words.download_verified.clone());
        }
        None => log(words.download_no_checksums.clone()),
    }
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let exe = if os == "windows" {
        "engram.exe"
    } else {
        "engram"
    };
    let found =
        find_file(&unpacked, exe).ok_or_else(|| format!("{name} {} {exe}.", words.has_no))?;
    Ok((staging, found, release.version))
}

/// Claim a fresh directory on the requested volume; never reuse a sibling.
pub(super) fn binary_staging(dir: &Path) -> io::Result<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt as _;

    let mut index = 0u64;
    loop {
        let path = dir.join(format!(".gentle-install-{}-{index}", std::process::id()));
        #[cfg(unix)]
        let created = fs::DirBuilder::new().mode(0o700).create(&path);
        #[cfg(not(unix))]
        let created = fs::create_dir(&path);
        match created {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => index += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(windows)]
fn plain_entry(path: &Path) -> io::Result<fs::Metadata> {
    use std::os::windows::fs::MetadataExt as _;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_attributes() & 0x400 != 0 {
        // FILE_ATTRIBUTE_REPARSE_POINT includes junctions as well as symlinks.
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(metadata)
}

/// Bind the recovery record to the destination and both files. No stored paths.
#[cfg(windows)]
fn recovery_record(target: &Path, previous: &Path, next: &Path) -> io::Result<[u8; 32]> {
    use sha2::{Digest as _, Sha256};
    let mut record = Sha256::new();
    record.update(target.as_os_str().as_encoded_bytes());
    const MAX_BINARY: u64 = 512 * 1024 * 1024;
    for path in [previous, next] {
        let metadata = plain_entry(path)?;
        if !metadata.is_file() || metadata.len() > MAX_BINARY {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut file = fs::File::open(path)?.take(MAX_BINARY + 1);
        let mut hash = Sha256::new();
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        if file.limit() == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        record.update(hash.finalize());
    }
    Ok(record.finalize().into())
}

#[cfg(windows)]
fn recover_binary(dir: &Path, target: &Path) -> io::Result<()> {
    if target.try_exists()? {
        return Ok(());
    }
    // The install directory may be a junction; only trust plain recovery entries inside it.
    let names = regex::Regex::new(r"^\.gentle-install-[0-9]+-[0-9]+$").expect("staging name");
    for entry in fs::read_dir(dir)?.flatten() {
        let scratch = entry.path();
        if !names.is_match(&entry.file_name().to_string_lossy())
            || !plain_entry(&scratch).is_ok_and(|m| m.is_dir())
        {
            continue;
        }
        let marker = scratch.join("restore");
        let backup = scratch.join("previous");
        let staged = scratch.join("next");
        let mut record = [0u8; 32];
        if plain_entry(&marker).is_ok_and(|m| m.is_file() && m.len() == 32)
            && fs::File::open(&marker)
                .and_then(|mut f| f.read_exact(&mut record))
                .is_ok()
            && recovery_record(target, &backup, &staged).is_ok_and(|hash| hash == record)
        {
            move_exclusive(&backup, target)?;
            let _ = fs::remove_file(marker);
            let _ = fs::remove_file(staged);
            let _ = fs::remove_dir(scratch);
            break;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn copy_acl(original: &fs::File, copy: &fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    use windows::Win32::{Foundation::HANDLE, Security as sec};
    let src = HANDLE(original.as_raw_handle());
    let dst = HANDLE(copy.as_raw_handle());
    let mut flags = 0;
    // SAFETY: live file handles, writable flags and aligned descriptor storage.
    unsafe {
        GetVolumeInformationByHandleW(src, None, None, None, Some(&mut flags), None)?;
        if flags & 8 != 0 {
            // FILE_PERSISTENT_ACLS. A DACL fits in 64 KiB plus the descriptor header.
            let mut buf = vec![0u32; 16384 + 5];
            let sd = sec::PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast());
            let size = (buf.len() * 4) as u32;
            let dacl = sec::DACL_SECURITY_INFORMATION;
            sec::GetKernelObjectSecurity(src, dacl.0, Some(sd), size, &mut 0)?;
            sec::SetKernelObjectSecurity(dst, dacl, sd)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
use std::ffi::c_char;
#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn fgetxattr(fd: i32, key: *const c_char, buf: *mut u8, len: usize) -> isize;
    fn fsetxattr(fd: i32, key: *const c_char, buf: *const u8, n: usize, flags: i32) -> i32;
    fn fremovexattr(fd: i32, key: *const c_char) -> i32;
}

#[cfg(target_os = "linux")]
fn access_acl(file: &fs::File) -> io::Result<Option<Vec<u8>>> {
    use std::os::fd::AsRawFd as _;
    let key = c"system.posix_acl_access".as_ptr();
    let mut buf = vec![0u8; 65536]; // Linux XATTR_SIZE_MAX
    // SAFETY: live descriptor, static key and writable buffer of exactly buf.len() bytes.
    let n = unsafe { fgetxattr(file.as_raw_fd(), key, buf.as_mut_ptr(), buf.len()) };
    if n < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ENODATA)
            || error.kind() == io::ErrorKind::Unsupported
        {
            Ok(None)
        } else {
            Err(error)
        };
    }
    buf.truncate(n as usize);
    Ok(Some(buf))
}

#[cfg(target_os = "linux")]
fn copy_acl(original: &fs::File, copy: &fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;
    let key = c"system.posix_acl_access".as_ptr();
    let dst = copy.as_raw_fd();
    if let Some(buf) = access_acl(original)? {
        // SAFETY: live descriptor, static key and exactly the bytes read from the original.
        if unsafe { fsetxattr(dst, key, buf.as_ptr(), buf.len(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    } else {
        // Remove any ACL inherited from the staging directory.
        // SAFETY: live descriptor and static NUL-terminated key.
        if unsafe { fremovexattr(dst, key) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ENODATA)
                && error.kind() != io::ErrorKind::Unsupported
            {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn access_acl(file: &fs::File) -> io::Result<Option<Vec<u8>>> {
    use std::ffi::{CStr, c_char, c_void};
    use std::os::fd::AsRawFd as _;
    unsafe extern "C" {
        fn acl_get_fd(fd: i32) -> *mut c_void;
        fn acl_to_text(acl: *mut c_void, len: *mut isize) -> *mut c_char;
        fn acl_free(obj: *mut c_void) -> i32;
    }
    // SAFETY: the descriptor stays live. Darwin owns the ACL and its NUL-terminated
    // text until acl_free; copy the text before releasing each allocation once.
    unsafe {
        let acl = acl_get_fd(file.as_raw_fd());
        if acl.is_null() {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::Unsupported => Ok(None),
                _ => Err(error),
            };
        }
        let text = acl_to_text(acl, std::ptr::null_mut());
        let result = if text.is_null() {
            Err(io::Error::last_os_error())
        } else {
            let bytes = CStr::from_ptr(text).to_bytes().to_vec();
            acl_free(text.cast());
            Ok(Some(bytes))
        };
        acl_free(acl);
        result
    }
}

#[cfg(unix)]
fn verify_access(current: &fs::File, saved: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let a = current.metadata()?;
    let b = saved.metadata()?;
    if (a.uid(), a.gid(), a.mode()) != (b.uid(), b.gid(), b.mode()) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if access_acl(current)? != access_acl(saved)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(())
}

/// Both the backup and the published executable must retain file-level access.
fn copy_access(original: &fs::File, copy: &fs::File) -> io::Result<()> {
    let metadata = original.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, fchown};
        let dst = copy.metadata()?;
        if (dst.uid(), dst.gid()) != (metadata.uid(), metadata.gid()) {
            fchown(copy, Some(metadata.uid()), Some(metadata.gid()))?;
        }
    }
    copy.set_permissions(metadata.permissions())?;
    #[cfg(any(windows, target_os = "linux"))]
    copy_acl(original, copy)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd as _;
        unsafe extern "C" {
            fn fcopyfile(src: i32, dst: i32, state: *mut std::ffi::c_void, flags: u32) -> i32;
        }
        let (src, dst) = (original.as_raw_fd(), copy.as_raw_fd());
        // SAFETY: live descriptors, default state and COPYFILE_ACL only.
        if unsafe { fcopyfile(src, dst, std::ptr::null_mut(), 1) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Keep the installed name in place until publication, even on volumes without
/// hard links. Never follow or truncate an existing backup entry.
fn backup_binary(mut original: fs::File, backup: &Path) -> io::Result<()> {
    let len = original.metadata()?.len();
    let mut options = fs::File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0xc0040000); // + WRITE_DAC
    let mut copy = options.open(backup)?;
    if io::copy(&mut original, &mut copy)? != len {
        return Err(io::ErrorKind::InvalidData.into());
    }
    copy_access(&original, &copy)?;
    copy.sync_all()?;
    verify_copy(original, copy)
}

fn verify_copy(mut original: impl io::Read + io::Seek, mut copy: fs::File) -> io::Result<()> {
    original.rewind()?;
    copy.rewind()?;
    let mut expected = [0u8; 16 * 1024];
    let mut actual = [0u8; 16 * 1024];
    loop {
        let n = original.read(&mut expected)?;
        if n == 0 {
            if copy.read(&mut actual)? != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(());
        }
        copy.read_exact(&mut actual[..n])?;
        if expected[..n] != actual[..n] {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

#[cfg(unix)]
fn binary_id(file: &fs::File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn binary_id(file: &fs::File) -> io::Result<(u32, u32, u32)> {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the live handle and info is writable for the duration of the call.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

fn open_plain_binary(path: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    let metadata = plain_entry(path)?;
    #[cfg(unix)]
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::File::open(path)
}

/// Pin the file identity across the download and retain the exact bytes checked for Engram.
#[derive(Debug)]
pub(super) struct UpgradeTarget {
    pub(super) path: PathBuf,
    pub(super) bytes: Vec<u8>,
    original: fs::File,
}

impl UpgradeTarget {
    pub(super) fn capture(path: PathBuf) -> io::Result<Self> {
        let mut original = open_plain_binary(&path)?;
        let mut bytes = Vec::new();
        original.read_to_end(&mut bytes)?;
        // If another writer edits this file in place it may itself have to
        // become the replacement during conflict recovery.
        #[cfg(windows)]
        let original = pin_binary(original, &path)?;
        Ok(Self {
            path,
            bytes,
            original,
        })
    }
}

fn open_pinned_binary(path: &Path, pinned: &fs::File) -> io::Result<fs::File> {
    let current = open_plain_binary(path)?;
    if binary_id(&current)? != binary_id(pinned)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(current)
}

#[cfg(test)]
thread_local! {
    static BEFORE_REPLACE: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    #[cfg(target_os = "linux")]
    static EXCHANGE_ERROR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    #[cfg(target_os = "linux")]
    static ON_VACANCY: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn native_exchange(_staged: &Path, _target: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn native_exchange(staged: &Path, target: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
    #[cfg(all(test, target_os = "linux"))]
    if let Some(errno) = EXCHANGE_ERROR.take() {
        return Err(io::Error::from_raw_os_error(errno));
    }
    let staged = CString::new(staged.as_os_str().as_bytes())?;
    let target = CString::new(target.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    // SAFETY: both paths remain live and NUL-terminated throughout the call.
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            staged.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    #[cfg(target_os = "macos")]
    // SAFETY: both paths remain live and NUL-terminated throughout the call.
    let status = unsafe { libc::renamex_np(staged.as_ptr(), target.as_ptr(), libc::RENAME_SWAP) };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn exchange_binary(staged: &Path, target: &Path) -> io::Result<PathBuf> {
    let result = native_exchange(staged, target);
    #[cfg(target_os = "linux")]
    if matches!(
        result.as_ref().err().and_then(io::Error::raw_os_error),
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
    ) {
        let spare = staged.with_added_extension("displaced");
        replace_exclusive(staged, target, &spare)?;
        return Ok(spare);
    }
    result.map(|()| staged.to_path_buf())
}

// Linux filesystems without exchange (e.g. exFAT): never overwrite a
// competitor during the vacancy, including when undoing a conflict.
#[cfg(unix)]
fn replace_exclusive(from: &Path, target: &Path, spare: &Path) -> io::Result<()> {
    move_exclusive(target, spare)?;
    #[cfg(all(test, target_os = "linux"))]
    if let Some(intervene) = ON_VACANCY.take() {
        intervene(target);
    }
    if let Err(e) = move_exclusive(from, target) {
        let _ = move_exclusive(spare, target);
        return Err(e);
    }
    Ok(())
}

/// Validate the actual backup name without another fallible move. Even a
/// failed ReplaceFileW can leave the only copy there (error 1177).
#[cfg(windows)]
fn exchange_binary(staged: &Path, target: &Path) -> io::Result<PathBuf> {
    use windows::Win32::Storage::FileSystem::{REPLACE_FILE_FLAGS, ReplaceFileW};
    use windows::core::HSTRING;

    let displaced = staged.with_added_extension("displaced");
    match fs::symlink_metadata(&displaced) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
    }
    for path in [staged, target] {
        if !plain_entry(path)?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    // SAFETY: all paths are live, NUL-terminated strings. The reserved
    // parameters are null; do not ignore ACL merge errors.
    let result = unsafe {
        ReplaceFileW(
            &HSTRING::from(target),
            &HSTRING::from(staged),
            &HSTRING::from(displaced.as_path()),
            REPLACE_FILE_FLAGS(0),
            None,
            None,
        )
    };
    match result {
        Ok(()) => Ok(displaced),
        Err(error) => {
            // Never replace a writer that filled the vacancy. The caller
            // retains and reports any displaced entry we cannot put back.
            let _ = move_exclusive(&displaced, target);
            // windows-rs returns HRESULT_FROM_WIN32, but the installer's
            // sharing-violation guidance expects a raw Win32 error code.
            let hr = error.code().0;
            Err(if hr as u32 >> 16 == 0x8007 {
                io::Error::from_raw_os_error(hr & 0xffff)
            } else {
                error.into()
            })
        }
    }
}

/// Undo with moves, never reverse ReplaceFileW: it could merge a later
/// writer's more permissive ACL onto the displaced file.
#[cfg(windows)]
fn restore_shared_binary(staged: &Path, target: &Path, displaced: &Path) -> io::Result<()> {
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle, RawHandle};
    use std::ptr::null_mut;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileTransactedW};
    use windows::core::HSTRING;

    #[link(name = "KtmW32")]
    unsafe extern "system" {
        fn CreateTransaction(
            attributes: RawHandle,
            guid: RawHandle,
            options: u32,
            isolation: u32,
            flags: u32,
            timeout: u32,
            description: *mut u16,
        ) -> RawHandle;
        fn CommitTransaction(transaction: RawHandle) -> i32;
    }

    let displaced = HSTRING::from(displaced);
    let staged = HSTRING::from(staged);
    let target = HSTRING::from(target);
    // SAFETY: optional inputs are null and all transaction settings use defaults.
    let tx = unsafe { CreateTransaction(null_mut(), null_mut(), 0, 0, 0, 0, null_mut()) };
    if tx == std::ptr::without_provenance_mut(usize::MAX) {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the new handle belongs to us. Closing it before commit aborts
    // all moves, leaving the displaced file at the reported staging path.
    let _transaction = unsafe { OwnedHandle::from_raw_handle(tx) };
    for (from, to) in [(&target, &staged), (&displaced, &target)] {
        // SAFETY: paths and transaction are live; no callback or replacement.
        unsafe { MoveFileTransactedW(from, to, None, None, MOVE_FILE_FLAGS(0), HANDLE(tx))? };
    }
    // SAFETY: _transaction still owns the handle.
    if unsafe { CommitTransaction(tx) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn pin_binary(file: fs::File, path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    // Keep the identity pinned without a read/write share requirement when
    // ReplaceFileW opens the replacement for exclusive access.
    let pin = fs::File::options().access_mode(0).open(path)?;
    if binary_id(&pin)? != binary_id(&file)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(pin)
}

fn pending_displacement(staged: &Path) -> Option<PathBuf> {
    let path = staged.with_added_extension("displaced");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => Some(path),
    }
}

/// The lock coordinates our installers, not other writers. Check the entry
/// actually displaced by the exchange, not just the one we saw beforehand.
fn replace_binary(
    staged: &Path,
    target: &Path,
    before: impl Fn(&Path) -> io::Result<()>,
    after: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(test)]
    if let Some(intervene) = BEFORE_REPLACE.take() {
        intervene(target);
    }
    let displaced = exchange_binary(staged, target)?;
    if let Err(conflict) = before(&displaced) {
        // Never blindly overwrite a second writer during restoration either.
        // A second exchange keeps even a last-instant arrival at `staged`.
        after(target)?;
        #[cfg(test)]
        if let Some(intervene) = BEFORE_REPLACE.take() {
            intervene(target);
        }
        #[cfg(windows)]
        restore_shared_binary(staged, target, &displaced)?;
        #[cfg(unix)]
        if displaced == staged {
            native_exchange(staged, target)?;
        } else {
            replace_exclusive(&displaced, target, staged)?;
        }
        return Err(conflict);
    }
    Ok(())
}

// A stable sibling survives replacement. Closing the handle releases the lock,
// including on process exit; never unlink a lock another updater could hold.
fn lock_binary(target: &Path) -> io::Result<fs::File> {
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(target.with_added_extension("gentle-install.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    Ok(lock)
}

pub(super) fn upgrade_binary(
    found: &Path,
    approved: &UpgradeTarget,
    words: &Words,
    mut valid: impl FnMut(&Path) -> bool,
) -> Result<(), String> {
    let target = &approved.path;
    let path = target.display();
    let error = format!("{} Engram: {path}", words.install_cant_replace);
    let failure = |e| format!("{error}: {e}");
    let dir = target.parent().ok_or_else(|| error.clone())?;
    let scratch = Staging(binary_staging(dir).map_err(failure)?);
    let name = if cfg!(windows) { "next.exe" } else { "next" };
    let next = scratch.0.join(name);
    let backup = scratch.0.join("previous");
    let candidate = scratch.0.join("candidate");
    fs::copy(found, &next).map_err(failure)?;
    // Rollback must compare against the staged bytes even if the download disappears.
    fs::File::open(&next)
        .and_then(|file| backup_binary(file, &candidate))
        .map_err(failure)?;
    if !valid(&next) {
        return Err(error);
    }
    let _lock = lock_binary(target).map_err(failure)?;
    let current = open_pinned_binary(target, &approved.original).map_err(failure)?;
    backup_binary(current, &backup).map_err(failure)?;
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        // GENERIC_READ | WRITE_DAC | FILE_WRITE_ATTRIBUTES, not write access to the executable.
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0x80040100);
    }
    let published = options.open(&next).map_err(failure)?;
    let original = open_plain_binary(&backup).map_err(failure)?;
    copy_access(&original, &published).map_err(failure)?;
    #[cfg(windows)]
    let published = pin_binary(published, &next).map_err(failure)?;
    // The pinned original and the published handle both reflect in-place
    // chmod/ACL changes. Only the independent backup preserves the old grants.
    let checked = |path: &Path, pinned: &fs::File| -> io::Result<fs::File> {
        let current = open_pinned_binary(path, pinned)?;
        #[cfg(unix)]
        verify_access(&current, &original)?;
        Ok(current)
    };
    let snapshot = || io::Cursor::new(&approved.bytes);
    let installed = |p: &Path| verify_copy(snapshot(), checked(p, &approved.original)?);
    let update = |p: &Path| verify_copy(fs::File::open(&candidate)?, checked(p, &published)?);
    verify_copy(snapshot(), checked(&backup, &original).map_err(failure)?).map_err(failure)?;
    // Reserve and verify the working copy before risking the installed name.
    let restore = scratch.0.join("restore-copy");
    backup_binary(
        open_pinned_binary(&backup, &original).map_err(failure)?,
        &restore,
    )
    .map_err(failure)?;
    let copy = open_plain_binary(&restore).map_err(failure)?;
    #[cfg(windows)]
    let copy = pin_binary(copy, &restore).map_err(failure)?;
    let saved = |p: &Path| verify_copy(snapshot(), checked(p, &copy)?);
    saved(&restore).map_err(failure)?;
    installed(target).map_err(failure)?;
    if let Err(e) = replace_binary(&next, target, installed, update) {
        if let Some(displaced) = pending_displacement(&next) {
            std::mem::forget(scratch);
            if fs::symlink_metadata(&next).is_ok() && update(&next).is_err() {
                return Err(format!(
                    "{error} ({}; {}: {e})",
                    next.display(),
                    displaced.display()
                ));
            }
            return Err(format!("{error} ({}: {e})", displaced.display()));
        }
        if update(&next).is_err() {
            std::mem::forget(scratch);
            return Err(format!("{error} ({}: {e})", next.display()));
        }
        return Err(
            if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33 | 1224)) {
                format!("{error}: {e}. {}", words.engram_close)
            } else {
                failure(e)
            },
        );
    }
    if valid(target) {
        return Ok(());
    }
    // Never exchange the independent backup itself: a second writer can
    // modify the restored file before we undo a conflicting rollback.
    let mut recovery = backup.display().to_string();
    let rollback = (|| -> io::Result<()> {
        let vacant = match fs::symlink_metadata(target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => return Err(e),
            Ok(_) => {
                update(target)?;
                false
            }
        };
        saved(&restore)?;
        if vacant {
            #[cfg(test)]
            if let Some(intervene) = BEFORE_REPLACE.take() {
                intervene(target);
            }
            return move_exclusive(&restore, target);
        }
        let result = replace_binary(&restore, target, update, saved);
        if result.is_err()
            && saved(&restore).is_err()
            && !matches!(fs::symlink_metadata(&restore), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            recovery = format!("{recovery}; {}", restore.display());
        }
        result
    })();
    if let Err(e) = rollback {
        std::mem::forget(scratch);
        if let Some(displaced) = pending_displacement(&restore) {
            recovery = format!("{recovery}; {}", displaced.display());
        }
        return Err(format!("{error} ({recovery}: {e})"));
    }
    Err(error)
}

fn copy_executable(found: &Path, mut output: fs::File) -> io::Result<()> {
    let mut source = fs::File::open(found)?;
    io::copy(&mut source, &mut output)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        output.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Copy the download once per target and publish the complete file by rename.
pub(super) fn place_binary(found: &Path, target: &Path, words: &Words) -> Result<(), String> {
    let dir = target
        .parent()
        .filter(|_| target.file_name().is_some())
        .ok_or_else(|| format!("{} {}", words.error_install, target.display()))?;
    fs::create_dir_all(dir)
        .map_err(|e| format!("{} {}: {e}", words.error_create, dir.display()))?;
    let install_error = |e| format!("{} {}: {e}", words.error_install, target.display());
    let scratch = binary_staging(dir).map_err(install_error)?;
    let staged = scratch.join("next");
    let output = fs::File::create_new(&staged).map_err(|e| {
        let _ = fs::remove_dir(&scratch);
        install_error(e)
    })?;
    let result = copy_executable(found, output).and_then(|()| fs::rename(&staged, target));
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    let _ = fs::remove_dir(&scratch);
    result.map_err(install_error)
}

// ── Mermaid diagram renderer ───────────────────────────────────────────────

/// merman's CLI archive for `os`/`arch` (`std::env::consts`).
pub fn merman_asset(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "aarch64") => "merman-cli-aarch64-apple-darwin.tar.xz",
        ("macos", "x86_64") => "merman-cli-x86_64-apple-darwin.tar.xz",
        ("linux", "x86_64") => "merman-cli-x86_64-unknown-linux-gnu.tar.xz",
        ("linux", "aarch64") => "merman-cli-aarch64-unknown-linux-gnu.tar.xz",
        ("windows", "x86_64") => "merman-cli-x86_64-pc-windows-msvc.zip",
        _ => return None,
    })
}

fn merman_exe() -> &'static str {
    if cfg!(windows) {
        "merman-cli.exe"
    } else {
        "merman-cli"
    }
}

/// The installed diagram renderer, if any.
pub fn merman_bin() -> Option<PathBuf> {
    let bin = toolchain_dir()?.join("bin").join(merman_exe());
    bin.is_file().then_some(bin)
}

/// merman's CLI into `<toolchain>/bin`, verified against the checksum its
/// release publishes next to each archive.
pub fn install_merman(log: &Log, words: &Words) -> Result<PathBuf, String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    let name = merman_asset(std::env::consts::OS, std::env::consts::ARCH)
        .ok_or_else(|| words.merman_no_build.clone())?;
    let url = format!("{MERMAN_RELEASES}/v{MERMAN_VERSION}/{name}");
    let sums = get_text(&format!("{url}.sha256"), false, words)?;
    let staging = Staging::new(&toolchain, "merman-download", words)?;
    let archive = staging.0.join(name);
    log(format!("{} {MERMAN_VERSION})…", words.merman_downloading));
    let digest = download(&url, &archive, log, words)?;
    verify(name, &digest, &sums, words)?;
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let exe = merman_exe();
    let found =
        find_file(&unpacked, exe).ok_or_else(|| format!("{name} {} {exe}.", words.has_no))?;
    let bin = toolchain.join("bin");
    let target = bin.join(exe);
    place_binary(&found, &target, words)?;
    log(format!("{} {}.", words.merman_installed, bin.display()));
    Ok(target)
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if entry.file_name() == name {
            return Some(path);
        }
    }
    None
}

/// Move the single folder an archive unpacked to into `target`, replacing
/// what was there.
fn install_root(unpacked: &Path, target: &Path, what: &str, words: &Words) -> Result<(), String> {
    let root = fs::read_dir(unpacked)
        .ok()
        .and_then(|entries| entries.flatten().map(|e| e.path()).find(|p| p.is_dir()))
        .ok_or_else(|| format!("{what} {}", words.error_layout))?;
    if target.exists() {
        fs::remove_dir_all(target).map_err(|e| {
            format!(
                "{} {what} {} {} ({e}). {}",
                words.install_cant_replace,
                words.remote_in,
                target.display(),
                words.error_close_and_retry
            )
        })?;
    }
    fs::rename(&root, target).map_err(|e| {
        format!(
            "{} {what} {} {}: {e}",
            words.install_cant_move,
            words.download_into,
            target.display()
        )
    })
}

// ── Java and Maestro ───────────────────────────────────────────────────────

/// The latest Temurin JRE into `<toolchain>/java`, verified against the
/// checksum Adoptium publishes. Never touches a system Java.
pub fn install_java_runtime(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    install_java_runtime_into(
        &toolchain.join("java"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        log,
        words,
    )
}

/// The latest Temurin JRE built for `os` and `arch` into the folder
/// `target` here (a backend's is copied there from it).
pub fn install_java_runtime_into(
    target: &Path,
    os: &str,
    arch: &str,
    log: &Log,
    words: &Words,
) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    let query = java_runtime_query(os, arch).ok_or_else(|| words.java_no_build.clone())?;
    log(format!(
        "{} {JAVA_FEATURE} {}",
        words.java_looking_up_prefix, words.java_looking_up_suffix
    ));
    let package = parse_java_runtime(&get_text(&query, false, words)?)
        .ok_or_else(|| words.java_unreadable.clone())?;
    let staging = Staging::new(&toolchain, "java-download", words)?;
    let archive = staging.0.join(&package.name);
    log(format!("{} {}…", words.download_downloading, package.name));
    let digest = download(&package.url, &archive, log, words)?;
    if digest != package.sha256 {
        return Err(format!("{} {}", package.name, words.error_checksum));
    }
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let target = target.to_path_buf();
    install_root(&unpacked, &target, words.java_runtime.as_str(), words)?;
    log(format!("{} {}.", words.java_installed, target.display()));
    Ok(())
}

/// The latest Maestro CLI release into `<toolchain>/maestro`, verified
/// against the release's `checksums_sha256.txt`.
pub fn install_maestro_release(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    install_maestro_into(&toolchain.join("maestro"), log, words)
}

/// The latest Maestro CLI release (one for every system) into the folder
/// `target` here.
pub fn install_maestro_into(target: &Path, log: &Log, words: &Words) -> Result<(), String> {
    const NAME: &str = "maestro.zip";
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    log(words.maestro_looking_up.clone());
    let release = parse_release(&get_text(MAESTRO_LATEST, true, words)?)
        .ok_or_else(|| words.maestro_unreadable.clone())?;
    let asset = |wanted: &str| {
        release
            .assets
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, url)| url.clone())
    };
    let url = asset(NAME)
        .ok_or_else(|| format!("Maestro {} {} {NAME}.", release.version, words.has_no))?;
    let sums = asset("checksums_sha256.txt")
        .ok_or_else(|| format!("Maestro {} {}", release.version, words.maestro_no_checksums))?;
    let staging = Staging::new(&toolchain, "maestro-download", words)?;
    let archive = staging.0.join(NAME);
    log(format!(
        "{} {} {}",
        words.maestro_downloading, release.version, words.maestro_size_suffix
    ));
    let digest = download(&url, &archive, log, words)?;
    verify(NAME, &digest, &get_text(&sums, false, words)?, words)?;
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let target = target.to_path_buf();
    install_root(&unpacked, &target, "Maestro", words)?;
    log(format!(
        "Maestro {} {} {}.",
        release.version,
        words.installed_in,
        target.display()
    ));
    Ok(())
}

// ── uv (for gentle-stream) ─────────────────────────────────────────────────

/// The uv that installs the music player: the version and checksums Gentle
/// Shell's own `/gentle:music` offer pins (`scripts/installer-downloads.mjs`).
const UV_VERSION: &str = "0.13.6";

/// uv's release archive and its sha256 for `(os, arch)` as
/// `std::env::consts` names them; gentle-stream runs on macOS and Linux only.
pub fn uv_asset(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => (
            "uv-aarch64-apple-darwin.tar.gz",
            "60fbd5c8a1ed681845eea28d9d622fcde03c51e91a43465b64a1e17db1ed3472",
        ),
        ("macos", "x86_64") => (
            "uv-x86_64-apple-darwin.tar.gz",
            "63ba17fdda55ad1a230d4b37fc6017ffa10c23688c83818bd3bfdf914c652a02",
        ),
        ("linux", "x86_64") => (
            "uv-x86_64-unknown-linux-gnu.tar.gz",
            "f29c3e94ffabd7e6f3ba521dba169a9b7ec12100bf3257087f0f24f6123f3645",
        ),
        ("linux", "aarch64") => (
            "uv-aarch64-unknown-linux-gnu.tar.gz",
            "229e194255c7958d86d56e8790d969a6f74736592133f0dfd0076f754c642c1d",
        ),
        _ => return None,
    })
}

/// The pinned uv into `target` (its executable only), verified against the
/// pinned checksum; nothing happens when that uv is already there.
pub fn install_uv(target: &Path, log: &Log, words: &Words) -> Result<(), String> {
    if capture(target, &["--version"])
        .is_some_and(|(ok, out)| ok && out.starts_with(&format!("uv {UV_VERSION} ")))
    {
        return Ok(());
    }
    download_uv(
        target,
        std::env::consts::OS,
        std::env::consts::ARCH,
        log,
        words,
    )
}

/// The pinned uv built for `os` and `arch` into `target` here (a backend's
/// is copied there from it), verified against the pinned checksum.
pub fn download_uv(
    target: &Path,
    os: &str,
    arch: &str,
    log: &Log,
    words: &Words,
) -> Result<(), String> {
    let (name, sha256) = uv_asset(os, arch).ok_or_else(|| words.uv_no_build.clone())?;
    let dir = target.parent().ok_or_else(|| words.uv_no_target.clone())?;
    fs::create_dir_all(dir)
        .map_err(|e| format!("{} {}: {e}", words.error_create, dir.display()))?;
    let staging = Staging::new(dir, "uv-download", words)?;
    let archive = staging.0.join(name);
    log(format!("{} uv {UV_VERSION}…", words.download_downloading));
    let digest = download(
        &format!("https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/{name}"),
        &archive,
        log,
        words,
    )?;
    if digest != sha256 {
        return Err(format!("{name} {}", words.error_pinned_checksum));
    }
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let uv = find_file(&unpacked, "uv").ok_or_else(|| words.uv_no_executable.clone())?;
    fs::copy(&uv, target).map_err(|e| format!("{} uv: {e}", words.error_install))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(target, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{} {e}", words.uv_cant_chmod))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The Docs screen names the renderer's version and repository.
    #[test]
    fn the_renderer_source_names_its_version_and_repository() {
        assert_eq!(
            diagram_renderer_source(),
            "merman 0.10.0 from github.com/Latias94/merman"
        );
    }

    /// A connection that drops halfway resumes with a Range request, and the
    /// digest covers the whole file exactly once.
    #[test]
    fn a_dropped_download_resumes_where_it_stopped() {
        use sha2::{Digest as _, Sha256};
        use std::io::{BufRead as _, BufReader};
        use std::net::TcpListener;
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let served = body.clone();
        let server = std::thread::spawn(move || {
            let mut ranges = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut from = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        from = v.trim().trim_end_matches('-').parse::<usize>().ok();
                    }
                }
                ranges.push(from);
                let mut stream = stream;
                match from {
                    // First answer: the full length promised, a third sent, then hang up.
                    None => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                            served.len()
                        );
                        stream.write_all(head.as_bytes()).unwrap();
                        stream.write_all(&served[..100_000]).unwrap();
                    }
                    Some(from) => {
                        let rest = &served[from..];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\n\r\n",
                            rest.len(),
                            served.len() - 1,
                            served.len()
                        );
                        stream.write_all(head.as_bytes()).unwrap();
                        stream.write_all(rest).unwrap();
                    }
                }
            }
            ranges
        });
        let dir = std::env::temp_dir().join(format!("gs-fetch-resume-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("file.bin");
        let digest = download(
            &format!("http://127.0.0.1:{port}/file.bin"),
            &dest,
            &|_| {},
            &Words::english(),
        )
        .unwrap();
        assert_eq!(server.join().unwrap(), vec![None, Some(100_000)]);
        assert_eq!(fs::read(&dest).unwrap(), body);
        let expected: String = Sha256::digest(&body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(digest, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_the_newest_qualifying_node_22_lts() {
        let index = json!([
            {"version": "v24.2.0", "lts": false},
            {"version": "v23.11.0", "lts": false},
            {"version": "v22.21.1", "lts": "Jod"},
            {"version": "v22.19.0", "lts": "Jod"},
            {"version": "v22.18.0", "lts": "Jod"},
            {"version": "v20.19.0", "lts": "Iron"}
        ]);
        assert_eq!(pick_node22(&index).as_deref(), Some("v22.21.1"));
        let too_old =
            json!([{"version": "v22.18.0", "lts": "Jod"}, {"version": "v22.20.0", "lts": false}]);
        assert_eq!(pick_node22(&too_old), None);
    }

    #[test]
    fn node_assets_per_platform() {
        let v = "v22.21.1";
        assert_eq!(
            node_asset(v, "macos", "aarch64").as_deref(),
            Some("node-v22.21.1-darwin-arm64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "macos", "x86_64").as_deref(),
            Some("node-v22.21.1-darwin-x64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "linux", "x86_64").as_deref(),
            Some("node-v22.21.1-linux-x64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "linux", "aarch64").as_deref(),
            Some("node-v22.21.1-linux-arm64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "windows", "x86_64").as_deref(),
            Some("node-v22.21.1-win-x64.zip")
        );
        assert_eq!(
            node_asset(v, "windows", "aarch64").as_deref(),
            Some("node-v22.21.1-win-arm64.zip")
        );
        assert_eq!(node_asset(v, "linux", "arm"), None);
        assert_eq!(node_asset(v, "freebsd", "x86_64"), None);
    }

    #[test]
    fn finds_an_asset_in_shasums256() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!(
            "{a}  node-v22.21.1-darwin-arm64.tar.gz\n{b}  node-v22.21.1-win-x64.zip\n{a}  node-v22.21.1-win-x64.7z\n"
        );
        assert_eq!(
            expected_digest(&sums, "node-v22.21.1-win-x64.zip"),
            Some("b".repeat(64))
        );
        assert_eq!(
            expected_digest(&sums, "node-v22.21.1-linux-x64.tar.gz"),
            None
        );
        assert!(
            verify(
                "node-v22.21.1-win-x64.zip",
                &"b".repeat(64),
                &sums,
                &Words::english()
            )
            .is_ok()
        );
        assert!(
            verify(
                "node-v22.21.1-win-x64.zip",
                &"c".repeat(64),
                &sums,
                &Words::english()
            )
            .is_err()
        );
        assert!(verify("missing.zip", &"c".repeat(64), &sums, &Words::english()).is_err());
    }

    fn binary_test_dir(tag: &str) -> Staging {
        let dir = std::env::temp_dir().join(format!("gs-place-{tag}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Staging(dir)
    }

    fn upgrade_binary(
        found: &Path,
        target: &Path,
        words: &Words,
        valid: impl FnMut(&Path) -> bool,
    ) -> Result<(), String> {
        let approved = UpgradeTarget::capture(target.to_path_buf()).unwrap();
        super::upgrade_binary(found, &approved, words, valid)
    }

    #[test]
    fn overlapping_engram_downloads_keep_their_files_private() {
        let dir = binary_test_dir("overlap");
        let words = Words::english();
        let first = engram_download_staging(&dir.0, &words).unwrap();
        let first_file = first.0.join("engram.exe");
        fs::write(&first_file, b"first").unwrap();

        let second = engram_download_staging(&dir.0, &words).unwrap();
        let second_file = second.0.join("engram.exe");
        fs::write(&second_file, b"second").unwrap();
        assert_eq!(fs::read(&first_file).unwrap(), b"first");
        drop(first);
        assert!(!first_file.exists());
        assert_eq!(fs::read(&second_file).unwrap(), b"second");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn fresh_engram_publication_moves_without_hard_links_or_replacement() {
        // Directories cannot be hard-linked, and a plain rename would replace an empty one.
        let dir = binary_test_dir("exclusive-move");
        let staged = dir.0.join("staged");
        let occupied = dir.0.join("occupied");
        let target = dir.0.join("target");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("engram"), b"fresh").unwrap();
        fs::create_dir(&occupied).unwrap();

        assert!(move_exclusive(&staged, &occupied).is_err());
        assert!(fs::read_dir(&occupied).unwrap().next().is_none());
        assert_eq!(fs::read(staged.join("engram")).unwrap(), b"fresh");

        move_exclusive(&staged, &target).unwrap();
        assert!(!staged.exists());
        assert_eq!(fs::read(target.join("engram")).unwrap(), b"fresh");
    }

    #[cfg(unix)]
    #[test]
    fn fresh_engram_publication_falls_back_only_for_unsupported_moves() {
        let dir = binary_test_dir("unsupported-move");
        let scratch = Staging(binary_staging(&dir.0).unwrap());
        let staged = scratch.0.join("next");
        fs::write(&staged, b"fresh").unwrap();
        let publish = |target: &Path, errno| {
            publish_after_move_error(&staged, target, io::Error::from_raw_os_error(errno))
        };

        let target = dir.0.join("engram");
        for errno in [libc::EEXIST, libc::EACCES, libc::EPERM] {
            assert_eq!(
                publish(&target, errno).unwrap_err().raw_os_error(),
                Some(errno)
            );
            assert!(!target.exists());
        }
        fs::write(&target, b"competitor").unwrap();
        assert_eq!(
            publish(&target, libc::ENOSYS).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&target).unwrap(), b"competitor");

        let unsupported = [libc::ENOSYS, libc::EINVAL, libc::EOPNOTSUPP];
        for errno in unsupported {
            publish(&dir.0.join(errno.to_string()), errno).unwrap();
        }
        drop(scratch);
        for errno in unsupported {
            assert_eq!(fs::read(dir.0.join(errno.to_string())).unwrap(), b"fresh");
        }
    }

    fn fresh_download(dir: &Path, words: &Words) -> Result<(Staging, PathBuf, String), String> {
        let staging = engram_download_staging(dir, words)?;
        let found = staging.0.join("download");
        fs::write(&found, b"fresh").unwrap();
        Ok((staging, found, "1.0.0".into()))
    }

    #[test]
    fn fresh_engram_install_respects_the_upgrade_lock_even_when_the_path_is_empty() {
        let dir = binary_test_dir("fresh-lock");
        let words = Words::english();
        let target = dir
            .0
            .join(format!("engram{}", std::env::consts::EXE_SUFFIX));
        let install =
            || install_engram_into(&dir.0, &|_| {}, &words, || fresh_download(&dir.0, &words));
        let lock = lock_binary(&target).unwrap();
        let error = install().unwrap_err();
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert!(!target.exists());
        drop(lock);
        install().unwrap();
        assert_eq!(fs::read(target).unwrap(), b"fresh");
    }

    #[test]
    fn fresh_engram_install_rechecks_the_lock_after_downloading_unlocked() {
        let dir = binary_test_dir("fresh-relock");
        let words = Words::english();
        let target = dir
            .0
            .join(format!("engram{}", std::env::consts::EXE_SUFFIX));
        let mut upgrade = None;
        let error = install_engram_into(&dir.0, &|_| {}, &words, || {
            upgrade = Some(lock_binary(&target).unwrap());
            fresh_download(&dir.0, &words)
        })
        .unwrap_err();
        assert!(upgrade.is_some());
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert!(!target.exists());
    }

    #[cfg(unix)]
    #[test]
    fn fresh_engram_install_refuses_a_dangling_symlink_before_downloading() {
        let dir = binary_test_dir("fresh-symlink");
        let target = dir.0.join("engram");
        std::os::unix::fs::symlink("missing", &target).unwrap();
        let error = install_engram_into(&dir.0, &|_| {}, &Words::english(), || {
            panic!("occupied destination should not start a download")
        })
        .unwrap_err();
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert_eq!(fs::read_link(target).unwrap(), Path::new("missing"));
    }

    #[test]
    fn fresh_engram_install_preserves_a_binary_that_appeared_during_download() {
        let dir = binary_test_dir("fresh-occupied");
        let words = Words::english();
        let target = dir
            .0
            .join(format!("engram{}", std::env::consts::EXE_SUFFIX));
        let other = dir.0.join("other");
        fs::write(&other, b"installed").unwrap();
        let original = fs::File::open(&other).unwrap();
        let error = install_engram_into(&dir.0, &|_| {}, &words, || {
            fs::rename(&other, &target).unwrap();
            fresh_download(&dir.0, &words)
        })
        .unwrap_err();
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert_eq!(fs::read(&target).unwrap(), b"installed");
        let current = fs::File::open(&target).unwrap();
        assert_eq!(binary_id(&current).unwrap(), binary_id(&original).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn fresh_engram_install_recovers_an_interrupted_swap_before_network_access() {
        let dir = binary_test_dir("fresh-offline");
        let target = dir.0.join("engram.exe");
        let scratch = binary_staging(&dir.0).unwrap();
        let backup = scratch.join("previous");
        let staged = scratch.join("next");
        fs::write(&backup, b"installed").unwrap();
        fs::write(&staged, b"update").unwrap();
        let record = recovery_record(&target, &backup, &staged).unwrap();
        fs::write(scratch.join("restore"), record).unwrap();

        let _ = install_engram_into(&dir.0, &|_| {}, &Words::english(), || {
            assert!(target.is_file(), "download started before recovery");
            Err("offline".into())
        });
        assert_eq!(fs::read(target).unwrap(), b"installed");
        assert!(!scratch.exists());
    }

    #[test]
    fn rollback_restores_the_original_when_the_engram_download_disappears() {
        let dir = binary_test_dir("lost-download");
        let words = Words::english();
        let target = dir.0.join("engram.exe");
        let mut download = Some(engram_download_staging(&dir.0, &words).unwrap());
        let found = download.as_ref().unwrap().0.join("engram.exe");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();

        let result = upgrade_binary(&found, &target, &words, |path| {
            if path != target {
                return true;
            }
            assert_eq!(fs::read(path).unwrap(), b"new");
            drop(download.take());
            false
        });
        assert!(!found.exists());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(
            result.unwrap_err(),
            format!(
                "{} Engram: {}",
                words.install_cant_replace,
                target.display()
            )
        );
    }

    #[test]
    fn rollback_uses_an_independent_snapshot_of_the_original() {
        let dir = binary_test_dir("snapshot");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let mut original = fs::File::options().write(true).open(&target).unwrap();
        let mut published = false;
        let result = upgrade_binary(&found, &target, &Words::english(), |path| {
            if path != target {
                return true;
            }
            published = true;
            // A writer holding the old file must not be able to change the backup.
            original.write_all(b"bad").unwrap();
            false
        });
        assert!(published, "{result:?}");
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn upgrade_and_rollback_preserve_explicit_access_grants() {
        let dir = binary_test_dir("acl");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        #[cfg(windows)]
        let acl = |grant: bool| {
            let mut cmd = std::process::Command::new("icacls.exe");
            cmd.arg(&target);
            if grant {
                cmd.args(["/grant", "*S-1-1-0:RX"]);
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{out:?}");
            out.stdout
        };
        #[cfg(target_os = "linux")]
        let acl = |grant: bool| {
            use std::os::{fd::AsRawFd as _, unix::fs::MetadataExt as _};
            let file = fs::File::open(&target).unwrap();
            let fd = file.as_raw_fd();
            let key = c"system.posix_acl_access".as_ptr();
            // Version 2: owner rwx, user 12345 rx, group none, mask rx, others none.
            let entries = [2, 0x70001, !0, 0x50002, 12345, 4, !0, 0x50010, !0, 32, !0];
            let mut buf = entries.map(u32::to_le_bytes);
            let len = std::mem::size_of_val(&buf);
            // SAFETY: live fixture fd, static key and buffer of exactly len bytes.
            unsafe {
                if grant {
                    assert_eq!(fsetxattr(fd, key, buf.as_ptr().cast(), len, 0), 0);
                }
                let n = fgetxattr(fd, key, buf.as_mut_ptr().cast(), len);
                assert_eq!(n, len as isize);
            }
            let meta = file.metadata().unwrap();
            (meta.uid(), meta.gid(), meta.mode(), buf)
        };
        acl(true);
        let before = acl(false);
        let mut published = false;
        let result = upgrade_binary(&found, &target, &Words::english(), |path| {
            published = path == target;
            !published
        });
        assert!(published && result.is_err(), "{result:?}");
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(acl(false), before);

        upgrade_binary(&found, &target, &Words::english(), |_| true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(acl(false), before);
    }

    #[test]
    fn another_upgrade_cannot_publish_during_validation_and_rollback() {
        let dir = binary_test_dir("contention");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        let other = dir.0.join("other");
        let words = Words::english();
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        fs::write(&other, b"later").unwrap();
        let result = upgrade_binary(&found, &target, &words, |path| {
            if path != target {
                return true;
            }
            assert_eq!(fs::read(path).unwrap(), b"new");
            assert!(upgrade_binary(&other, path, &words, |_| true).is_err());
            assert_eq!(fs::read(path).unwrap(), b"new");
            false
        });
        assert_eq!(
            result.unwrap_err(),
            format!(
                "{} Engram: {}",
                words.install_cant_replace,
                target.display()
            )
        );
        assert_eq!(fs::read(&target).unwrap(), b"old");
        upgrade_binary(&other, &target, &words, |_| true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"later");
    }

    #[test]
    fn upgrade_rejects_a_target_changed_during_staged_validation() {
        let dir = binary_test_dir("stale-target");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        let successor = dir.0.join("successor");
        fs::write(&found, b"new").unwrap();
        for replace in [true, false] {
            fs::write(&target, b"old").unwrap();
            let mut changed = false;
            let result = upgrade_binary(&found, &target, &Words::english(), |path| {
                assert_ne!(path, target, "published over a changed target");
                if replace {
                    fs::write(&successor, b"old").unwrap();
                    fs::rename(&successor, &target).unwrap();
                } else {
                    fs::write(&target, b"alt").unwrap();
                }
                changed = true;
                true
            });
            assert!(changed && result.is_err(), "{result:?}");
            let expected = if replace { b"old" } else { b"alt" };
            assert_eq!(fs::read(&target).unwrap(), expected);
        }
    }

    #[test]
    fn publication_preserves_changes_after_the_final_check() {
        change_after_final_check(false);
    }

    #[test]
    fn rollback_preserves_changes_after_the_final_check() {
        change_after_final_check(true);
    }

    fn change_after_final_check(rollback: bool) {
        let dir = binary_test_dir(if rollback {
            "late-rollback"
        } else {
            "late-publish"
        });
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        let other = dir.0.join("other");
        fs::write(&found, b"new").unwrap();
        for replace in [true, false] {
            fs::write(&target, b"old").unwrap();
            let identical = if rollback { b"new" } else { b"old" };
            fs::write(&other, identical).unwrap();
            let writer = fs::File::open(&other).unwrap();
            let mut backup = PathBuf::new();
            let result = upgrade_binary(&found, &target, &Words::english(), |path| {
                if path != target {
                    backup = path.with_file_name("previous");
                }
                if (path == target) == rollback {
                    BEFORE_REPLACE.set(Some(if replace {
                        |path| fs::rename(path.with_file_name("other"), path).unwrap()
                    } else {
                        |path| fs::write(path, b"edited").unwrap()
                    }));
                }
                path != target
            });
            assert!(BEFORE_REPLACE.take().is_none());
            if replace {
                let current = fs::File::open(&target).unwrap();
                assert_eq!(binary_id(&current).unwrap(), binary_id(&writer).unwrap());
                assert_eq!(fs::read(&target).unwrap(), identical);
            } else {
                assert_eq!(fs::read(&target).unwrap(), b"edited");
            }
            let error = result.unwrap_err();
            assert!(error.contains(&target.display().to_string()), "{error}");
            if rollback {
                assert!(error.contains(&backup.display().to_string()), "{error}");
                assert_eq!(fs::read(&backup).unwrap(), b"old");
            }
        }
    }

    #[test]
    fn restoring_a_conflict_keeps_a_second_writer_and_reports_its_path() {
        let dir = binary_test_dir("double-race");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let mut staged = PathBuf::new();
        let error = upgrade_binary(&found, &target, &Words::english(), |path| {
            assert_ne!(path, target);
            staged = path.to_path_buf();
            BEFORE_REPLACE.set(Some(|path| {
                let other = path.with_file_name("first");
                fs::write(&other, b"first").unwrap();
                fs::rename(other, path).unwrap();
                BEFORE_REPLACE.set(Some(|path| fs::write(path, b"second").unwrap()));
            }));
            true
        })
        .unwrap_err();
        assert_eq!(fs::read(&target).unwrap(), b"first");
        assert!(error.contains(&staged.display().to_string()), "{error}");
        assert_eq!(fs::read(staged).unwrap(), b"second");
    }

    #[test]
    fn rollback_conflicts_keep_both_writers_and_the_independent_backup() {
        let dir = binary_test_dir("rollback-double-race");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let mut original = fs::File::options().write(true).open(&target).unwrap();
        let mut backup = PathBuf::new();
        let error = upgrade_binary(&found, &target, &Words::english(), |path| {
            if path != target {
                backup = path.with_file_name("previous");
                return true;
            }
            original.write_all(b"bad").unwrap();
            BEFORE_REPLACE.set(Some(|path| {
                let other = path.with_file_name("first");
                fs::write(&other, b"first").unwrap();
                fs::rename(other, path).unwrap();
                BEFORE_REPLACE.set(Some(|path| fs::write(path, b"second").unwrap()));
            }));
            false
        })
        .unwrap_err();
        let restore = backup.with_file_name("restore-copy");
        assert_eq!(fs::read(&target).unwrap(), b"first");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        assert_eq!(fs::read(&restore).unwrap(), b"second");
        for path in [&backup, &restore] {
            assert!(error.contains(&path.display().to_string()), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn publication_and_rollback_preserve_late_permission_changes() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = binary_test_dir("late-permissions");
        let target = dir.0.join("engram");
        let found = dir.0.join("download");
        fs::write(&found, b"new").unwrap();
        for rollback in [false, true] {
            fs::write(&target, b"old").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o750)).unwrap();
            let result = upgrade_binary(&found, &target, &Words::english(), |path| {
                if (path == target) == rollback {
                    BEFORE_REPLACE.set(Some(|path| {
                        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
                    }));
                }
                path != target
            });
            assert!(result.is_err());
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::read(&target).unwrap(),
                if rollback { b"new" } else { b"old" }
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn publication_preserves_a_late_acl_change_with_unchanged_mode() {
        use std::os::{fd::AsRawFd as _, unix::fs::PermissionsExt as _};
        let dir = binary_test_dir("late-acl");
        let target = dir.0.join("engram");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o750)).unwrap();
        fs::write(&found, b"new").unwrap();
        // ACL v2: add user 12345 with rx; the mask keeps mode 0750.
        const ACL: [u32; 11] = [2, 0x70001, !0, 0x50002, 12345, 4, !0, 0x50010, !0, 32, !0];
        let result = upgrade_binary(&found, &target, &Words::english(), |path| {
            assert_ne!(path, target);
            BEFORE_REPLACE.set(Some(|path| {
                let file = fs::File::open(path).unwrap();
                let buf = ACL.map(u32::to_le_bytes);
                // SAFETY: the live fd, key and initialized bytes outlive the call.
                let status = unsafe {
                    fsetxattr(
                        file.as_raw_fd(),
                        c"system.posix_acl_access".as_ptr(),
                        buf.as_ptr().cast(),
                        std::mem::size_of_val(&buf),
                        0,
                    )
                };
                assert_eq!(status, 0);
            }));
            true
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        let file = fs::File::open(&target).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o750);
        let mut actual = [[0u8; 4]; ACL.len()];
        let len = std::mem::size_of_val(&actual);
        // SAFETY: live descriptor and a writable buffer of exactly len bytes.
        let n = unsafe {
            fgetxattr(
                file.as_raw_fd(),
                c"system.posix_acl_access".as_ptr(),
                actual.as_mut_ptr().cast(),
                len,
            )
        };
        assert_eq!(n, len as isize);
        assert_eq!(actual, ACL.map(u32::to_le_bytes));
    }

    #[test]
    fn publication_does_not_recreate_a_destination_removed_after_the_final_check() {
        let dir = binary_test_dir("late-remove");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let result = upgrade_binary(&found, &target, &Words::english(), |path| {
            assert_ne!(path, target);
            BEFORE_REPLACE.set(Some(|path| fs::remove_file(path).unwrap()));
            true
        });
        assert!(result.is_err());
        assert!(!target.exists());
    }

    #[test]
    fn rollback_does_not_replace_a_writer_that_fills_a_vacant_destination() {
        let dir = binary_test_dir("late-create");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let mut backup = PathBuf::new();
        let error = upgrade_binary(&found, &target, &Words::english(), |path| {
            if path != target {
                backup = path.with_file_name("previous");
                return true;
            }
            fs::remove_file(path).unwrap();
            BEFORE_REPLACE.set(Some(|path| fs::write(path, b"other").unwrap()));
            false
        })
        .unwrap_err();
        assert_eq!(fs::read(&target).unwrap(), b"other");
        assert!(error.contains(&backup.display().to_string()), "{error}");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
    }

    #[test]
    fn failed_validation_preserves_a_concurrent_upgrade_and_reports_the_backup() {
        let dir = binary_test_dir("concurrent");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        let successor = dir.0.join("successor");
        fs::write(&found, b"new").unwrap();
        for replace in [true, false] {
            fs::write(&target, b"old").unwrap();
            let mut backup = PathBuf::new();
            let error = upgrade_binary(&found, &target, &Words::english(), |path| {
                if path != target {
                    backup = path.with_file_name("previous");
                    return true;
                }
                if replace {
                    // A different install of even the same release owns the path now.
                    fs::write(&successor, b"new").unwrap();
                    fs::rename(&successor, path).unwrap();
                } else {
                    fs::write(path, b"later").unwrap();
                }
                false
            })
            .unwrap_err();
            let expected = if replace { "new" } else { "later" };
            assert_eq!(fs::read(&target).unwrap(), expected.as_bytes());
            assert!(error.contains(&backup.display().to_string()), "{error}");
            assert_eq!(fs::read(backup).unwrap(), b"old");
        }
    }

    #[test]
    fn failed_restore_preparation_never_publishes_the_update() {
        let dir = binary_test_dir("restore-blocked");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt as _;
        #[cfg(unix)]
        fs::set_permissions(&target, fs::Permissions::from_mode(0o750)).unwrap();
        fs::write(&found, b"new").unwrap();
        let old = fs::File::open(&target).unwrap();
        let result = upgrade_binary(&found, &target, &Words::english(), |path| {
            assert_ne!(path, target);
            fs::write(path.with_file_name("restore-copy"), b"occupied").unwrap();
            true
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        #[cfg(unix)]
        assert_eq!(old.metadata().unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(
            binary_id(&old).unwrap(),
            binary_id(&fs::File::open(target).unwrap()).unwrap()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unsupported_exchange_preserves_a_competitor_in_the_vacancy() {
        let dir = binary_test_dir("no-exchange");
        let target = dir.0.join("engram");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let mut spare = PathBuf::new();
        EXCHANGE_ERROR.set(Some(libc::EOPNOTSUPP));
        let error = upgrade_binary(&found, &target, &Words::english(), |path| {
            assert_ne!(path, target);
            spare = path.with_added_extension("displaced");
            BEFORE_REPLACE.set(Some(|path| fs::write(path, b"first").unwrap()));
            ON_VACANCY.set(Some(|path| {
                let mut other = fs::File::create_new(path).unwrap();
                other.write_all(b"second").unwrap();
            }));
            true
        })
        .unwrap_err();
        assert_eq!(fs::read(&target).unwrap(), b"second");
        assert_eq!(fs::read(&spare).unwrap(), b"first");
        assert!(error.contains(&spare.display().to_string()), "{error}");
        EXCHANGE_ERROR.set(Some(libc::EOPNOTSUPP));
        upgrade_binary(&found, &target, &Words::english(), |_| true).unwrap();
        assert_eq!(fs::read(target).unwrap(), b"new");
    }

    #[test]
    fn backup_failure_leaves_the_original_in_place_without_a_close_prompt() {
        let dir = binary_test_dir("backup");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let words = Words::english();
        let error = upgrade_binary(&found, &target, &words, |path| {
            assert_ne!(path, target);
            fs::write(path.with_file_name("previous"), b"occupied").unwrap();
            true
        })
        .unwrap_err();
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert!(!error.contains(&words.engram_close), "{error}");
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(target.with_added_extension("gentle-install.lock").is_file());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    }

    #[test]
    fn upgrades_validate_both_paths_and_restore_the_original() {
        let dir = binary_test_dir("upgrade");
        let target = dir.0.join("engram.exe");
        let found = dir.0.join("download");
        fs::write(&target, b"old").unwrap();
        fs::write(&found, b"new").unwrap();
        let words = Words::english();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            let mut options = fs::File::options();
            let _lock = options.read(true).share_mode(1).open(&target).unwrap();
            let error = upgrade_binary(&found, &target, &words, |_| true).unwrap_err();
            assert!(error.contains("Close Engram"), "{error}");
            assert_eq!(fs::read(&target).unwrap(), b"old");
        }
        for reject in [1, 2, 3] {
            let mut checks = 0;
            let result = upgrade_binary(&found, &target, &words, |path| {
                checks += 1;
                assert_eq!(fs::read(path).unwrap(), b"new");
                assert_eq!(path == target, checks == 2);
                if checks == 1 {
                    assert_eq!(fs::read(&target).unwrap(), b"old");
                    #[cfg(windows)]
                    assert!(path.ends_with("next.exe"));
                }
                checks != reject
            });
            assert_eq!(checks, reject.min(2));
            assert_eq!(result.is_ok(), reject == 3);
            let expected = if reject == 3 { b"new" } else { b"old" };
            assert_eq!(fs::read(&target).unwrap(), expected);
        }
    }

    #[test]
    fn replacing_a_binary_leaves_unrelated_siblings_untouched() {
        let dir = binary_test_dir("siblings");
        let found = dir.0.join("download");
        let target = dir.0.join("engram.exe");
        let new = dir.0.join(".engram.exe.new");
        let old = dir.0.join(".engram.exe.old");
        let other = dir.0.join("other");
        fs::write(&found, b"update").unwrap();
        fs::write(&target, b"installed").unwrap();
        fs::write(&old, b"unrelated backup").unwrap();
        fs::write(&other, b"unrelated data").unwrap();
        fs::hard_link(&other, &new).unwrap();

        place_binary(&found, &target, &Words::english()).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"update");
        assert_eq!(fs::read(&found).unwrap(), b"update");
        assert_eq!(fs::read(&other).unwrap(), b"unrelated data");
        assert_eq!(fs::read(&new).unwrap(), b"unrelated data");
        assert_eq!(fs::read(&old).unwrap(), b"unrelated backup");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 5);
    }

    #[test]
    fn failed_install_does_not_adopt_an_unrelated_backup() {
        let dir = binary_test_dir("missing");
        let target = dir.0.join("engram.exe");
        let old = dir.0.join(".engram.exe.old");
        fs::write(&old, b"unrelated backup").unwrap();

        let error = place_binary(&dir.0.join("missing"), &target, &Words::english()).unwrap_err();

        assert!(error.contains(&target.display().to_string()));
        assert!(!target.exists());
        assert_eq!(fs::read(&old).unwrap(), b"unrelated backup");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn fresh_engram_install_works_through_a_directory_junction() {
        let dir = binary_test_dir("junction");
        let bin = dir.0.join("bin");
        fs::create_dir(&bin).unwrap();
        let junction = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", "link", "bin"])
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert!(junction.status.success(), "{junction:?}");
        let words = Words::english();
        install_engram_into(&dir.0.join("link"), &|_| {}, &words, || {
            fresh_download(&dir.0, &words)
        })
        .unwrap();
        assert_eq!(fs::read(bin.join("engram.exe")).unwrap(), b"fresh");
    }

    #[cfg(windows)]
    #[test]
    fn failed_direct_replacement_never_moves_merman_aside() {
        let dir = binary_test_dir("merman");
        let found = dir.0.join("download");
        let target = dir.0.join(merman_exe());
        fs::write(&found, b"update").unwrap();
        fs::write(&target, b"installed").unwrap();
        let permissions = fs::metadata(&target).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&target, readonly).unwrap();

        let result = place_binary(&found, &target, &Words::english());
        fs::set_permissions(&target, permissions).unwrap();
        let error = result.unwrap_err();
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert_eq!(fs::read(&target).unwrap(), b"installed");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);

        place_binary(&found, &target, &Words::english()).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"update");
    }

    #[cfg(windows)]
    #[test]
    fn replacement_never_moves_a_directory_aside_as_a_binary() {
        let dir = binary_test_dir("directory");
        let found = dir.0.join("download");
        let target = dir.0.join("engram.exe");
        fs::write(&found, b"update").unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("data"), b"unrelated").unwrap();

        assert!(place_binary(&found, &target, &Words::english()).is_err());
        assert_eq!(fs::read(target.join("data")).unwrap(), b"unrelated");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn first_install_skips_an_existing_staging_directory() {
        let dir = binary_test_dir("first");
        let found = dir.0.join("download");
        let target = dir.0.join("engram");
        let existing = dir
            .0
            .join(format!(".gentle-install-{}-0", std::process::id()));
        fs::create_dir(&existing).unwrap();
        fs::write(existing.join("next"), b"unrelated").unwrap();
        fs::write(&found, b"download").unwrap();

        place_binary(&found, &target, &Words::english()).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"download");
        assert_eq!(fs::read(existing.join("next")).unwrap(), b"unrelated");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(target).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn fresh_engram_install_ignores_invalid_recovery_records() {
        let dir = binary_test_dir("invalid-record");
        let target = dir.0.join("engram.exe");
        let scratch = binary_staging(&dir.0).unwrap();
        let backup = scratch.join("previous");
        let staged = scratch.join("next");
        let marker = scratch.join("restore");
        fs::write(&staged, b"update").unwrap();
        fs::write(&backup, b"installed").unwrap();
        let record = recovery_record(&target, &backup, &staged).unwrap();
        let wrong_target = recovery_record(&dir.0.join("other.exe"), &backup, &staged).unwrap();
        let retry = || {
            let error =
                install_engram_into(&dir.0, &|_| {}, &Words::english(), || Err("offline".into()))
                    .unwrap_err();
            assert_eq!(error, "offline");
            assert!(!target.exists());
        };

        fs::write(&marker, b"../unrelated").unwrap();
        retry();
        fs::write(&marker, wrong_target).unwrap();
        retry();
        fs::write(&marker, record).unwrap();
        fs::write(&backup, b"unrelated").unwrap();
        retry();
        assert_eq!(fs::read(&backup).unwrap(), b"unrelated");
        assert_eq!(fs::read(&staged).unwrap(), b"update");
        assert_eq!(fs::read(&marker).unwrap(), record);
    }

    #[test]
    fn engram_assets_and_release() {
        assert_eq!(
            engram_asset("1.12.0", "macos", "aarch64").as_deref(),
            Some("engram_1.12.0_darwin_arm64.tar.gz")
        );
        assert_eq!(
            engram_asset("1.12.0", "linux", "x86_64").as_deref(),
            Some("engram_1.12.0_linux_amd64.tar.gz")
        );
        assert_eq!(
            engram_asset("1.12.0", "windows", "x86_64").as_deref(),
            Some("engram_1.12.0_windows_amd64.zip")
        );
        let release = parse_release(
            r#"{"tag_name":"v1.12.0","assets":[{"name":"checksums.txt","browser_download_url":"https://x/c"}]}"#,
        )
        .unwrap();
        assert_eq!(release.version, "1.12.0");
        assert_eq!(
            release.assets,
            vec![("checksums.txt".to_string(), "https://x/c".to_string())]
        );
    }

    #[test]
    fn java_runtime_query_and_package() {
        assert_eq!(
            java_runtime_query("macos", "aarch64").as_deref(),
            Some(
                "https://api.adoptium.net/v3/assets/latest/21/hotspot?os=mac&architecture=aarch64&image_type=jre&vendor=eclipse"
            )
        );
        assert!(
            java_runtime_query("windows", "x86_64")
                .unwrap()
                .contains("os=windows&architecture=x64")
        );
        assert_eq!(java_runtime_query("linux", "arm"), None);
        let json = r#"[{"binary":{"package":{"name":"OpenJDK21U-jre.tar.gz","link":"https://x/j.tar.gz","checksum":"ABC123"}}}]"#;
        assert_eq!(
            parse_java_runtime(json),
            Some(Package {
                name: "OpenJDK21U-jre.tar.gz".into(),
                url: "https://x/j.tar.gz".into(),
                sha256: "abc123".into(),
            })
        );
        assert_eq!(parse_java_runtime("[]"), None);
    }
}
