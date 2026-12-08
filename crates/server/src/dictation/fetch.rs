//! Downloads dictation runs on, into `<state>/dictation/`: the native
//! bundle (`native-<version>-<lane>/`) and the models (`models/<id>.gguf`).
//!
//! Every download is checked against its pin in `catalog` (size and
//! SHA-256) before anything is kept, and lands under a temporary name of
//! its own first (`<name>.<run>-<n>.partial`, `<run>` this run of the
//! server's tag): only a verified, complete download is renamed into
//! place, so a digest mismatch, a dropped connection or a cancel leaves
//! nothing behind, and two downloads of the same thing at once never write
//! into each other's files. A bundle is unpacked only after it is
//! verified, into an empty folder, and even then no entry may land outside
//! its folder. A bundle folder found without its `contract.json` is moved
//! aside and replaced.
//!
//! One server owns a state folder, so a temporary file there without this
//! run's tag was left by a run that ended mid-download (even one that had
//! the same pid); it is cleared the next time the same thing is fetched.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::catalog::{self, MODELS, Model, NATIVE_VERSION, NativeBundle, Pin};

const USER_AGENT: &str = concat!("gentle-shell-server/", env!("CARGO_PKG_VERSION"));

/// Why a download did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The cancel flag was raised; nothing was kept.
    Cancelled,
    /// It failed, saying why; nothing was kept.
    Failed(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the download was cancelled"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for FetchError {}

/// Told `(bytes done, bytes in all)` as a download goes.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

/// Where dictation keeps what it downloads.
pub fn dictation_dir(state: &Path) -> PathBuf {
    state.join("dictation")
}

/// Where `bundle` is unpacked.
pub fn native_dir(state: &Path, bundle: &NativeBundle) -> PathBuf {
    dictation_dir(state).join(format!("native-{NATIVE_VERSION}-{}", bundle.lane))
}

/// Where `model` is kept.
pub fn model_path(state: &Path, model: &Model) -> PathBuf {
    models_dir(state).join(format!("{}.gguf", model.id))
}

/// `bundle` unpacked, downloading it first when it isn't yet; its folder.
pub fn ensure_native(
    state: &Path,
    bundle: &NativeBundle,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<PathBuf, FetchError> {
    let target = native_dir(state, bundle);
    if is_unpacked(&target) {
        return Ok(target);
    }
    let dir = dictation_dir(state);
    create_dir(&dir)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let archive_name = format!("{name}.tar.gz");
    clear_stale(&dir, &archive_name);
    clear_stale(&dir, &name);
    let archive = Leftover(dir.join(temp_name(&archive_name)));
    download(bundle.pin(), &archive.0, progress, cancel)?;
    let unpacked = Leftover(dir.join(temp_name(&name)));
    extract_tar_gz(&archive.0, &unpacked.0).map_err(FetchError::Failed)?;
    let root = unpacked.0.join(bundle.root);
    if !root.is_dir() {
        return Err(FetchError::Failed(format!(
            "the transcribe.cpp bundle has no {} folder",
            bundle.root
        )));
    }
    if !is_unpacked(&root) {
        return Err(FetchError::Failed(format!(
            "the transcribe.cpp bundle has no {CONTRACT}"
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }
    // A folder there without its contract is no bundle (a copy cut short):
    // moved aside, and removed with it, so it can't block this one.
    let _aside = (target.exists() && !is_unpacked(&target)).then(|| {
        let aside = Leftover(dir.join(temp_name(&name)));
        if fs::rename(&target, &aside.0).is_err() {
            Leftover(target.clone()).remove();
        }
        aside
    });
    if let Err(error) = fs::rename(&root, &target) {
        // A folder can't be renamed over another: when a download running
        // at the same time moved its own in first, that one is used (it was
        // checked the same way). Ours goes with `unpacked`.
        if !is_unpacked(&target) {
            return Err(failed("could not move the bundle into", &target, error));
        }
    }
    Ok(target)
}

/// `model` kept, downloading it first when it isn't yet; its file.
pub fn ensure_model(
    state: &Path,
    model: &Model,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<PathBuf, FetchError> {
    fetch_model(state, model, &model.url(), progress, cancel)
}

/// `ensure_model` from `url` (a test serves it on loopback).
fn fetch_model(
    state: &Path,
    model: &Model,
    url: &str,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<PathBuf, FetchError> {
    let target = model_path(state, model);
    if is_complete(&target, model) {
        return Ok(target);
    }
    let dir = models_dir(state);
    create_dir(&dir)?;
    let name = file_name(&target);
    clear_stale(&dir, &name);
    let partial = Leftover(dir.join(temp_name(&name)));
    download(model.pin(url), &partial.0, progress, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }
    if let Err(error) = fs::rename(&partial.0, &target) {
        // A download running at the same time may hold it (on Windows a
        // file in use can't be replaced); its copy, once whole, is as good
        // as ours. Ours goes with `partial`.
        if !is_complete(&target, model) {
            return Err(failed("could not move the model into", &target, error));
        }
    }
    Ok(target)
}

/// Remove the model `id` (and any half-finished download of it); whether
/// there was one. Only the ids of models kept here (the catalog's and the
/// language identification model's) are accepted, so no other file can be
/// named.
pub fn delete_model(state: &Path, id: &str) -> Result<bool, String> {
    let model = catalog::kept_model(id).ok_or_else(|| format!("{id} is not a dictation model"))?;
    let target = model_path(state, model);
    clear_stale(&models_dir(state), &file_name(&target));
    match fs::remove_file(&target) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("could not delete {}: {error}", target.display())),
    }
}

/// The catalog models kept here, complete.
pub fn installed_models(state: &Path) -> Vec<&'static Model> {
    MODELS
        .iter()
        .filter(|model| is_installed(state, model))
        .collect()
}

/// Whether `model` is kept here, complete.
pub fn is_installed(state: &Path, model: &Model) -> bool {
    is_complete(&model_path(state, model), model)
}

/// Whether `bundle` is unpacked here.
pub fn native_ready(state: &Path, bundle: &NativeBundle) -> bool {
    is_unpacked(&native_dir(state, bundle))
}

/// Whether `path` holds `model` whole. Only a verified download is ever
/// renamed there, so its size is enough to tell.
fn is_complete(path: &Path, model: &Model) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == model.bytes)
}

/// The file a bundle folder holds once it is unpacked whole; the last thing
/// moved in is the folder itself, so having it means the rest is there.
const CONTRACT: &str = "contract.json";

/// Whether `dir` is an unpacked bundle.
fn is_unpacked(dir: &Path) -> bool {
    dir.join(CONTRACT).is_file()
}

fn models_dir(state: &Path) -> PathBuf {
    dictation_dir(state).join("models")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Told apart the temporary names this process gives out.
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// This run of the server, as its temporary names carry it: its pid and
/// when it first gave one out, so a later run that gets the same pid tells
/// its own from what an earlier one left.
fn run_tag() -> &'static str {
    static TAG: OnceLock<String> = OnceLock::new();
    TAG.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        format!("{}t{nanos:x}", std::process::id())
    })
}

/// A temporary name for `name` no other download uses:
/// `<name>.<run>-<n>.partial`.
fn temp_name(name: &str) -> String {
    let n = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    format!("{name}.{}-{n}.partial", run_tag())
}

/// Remove what an interrupted download of `name` left in `dir`: its
/// temporary files without this run's tag (left by a run that ended
/// mid-download; a state folder has one server), and the `<name>.partial`
/// older builds used. Those with this run's tag belong to downloads still
/// running. A name with a dot after `<name>.` belongs to another name
/// (the bundle's archive, `<name>.tar.gz.…`).
fn clear_stale(dir: &Path, name: &str) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    let live = format!("{}-", run_tag());
    for entry in read.flatten() {
        let file = entry.file_name();
        let Some(rest) = file
            .to_str()
            .and_then(|file| file.strip_prefix(name))
            .and_then(|rest| rest.strip_suffix(".partial"))
        else {
            continue;
        };
        let stale = match rest.strip_prefix('.') {
            None => rest.is_empty(),
            Some(tag) if tag.contains('.') => false,
            Some(tag) => !tag
                .strip_prefix(&live)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        };
        if stale {
            Leftover(entry.path()).remove();
        }
    }
}

/// A file or folder removed when dropped: an unfinished download, or what
/// is left of one once its result was moved into place.
struct Leftover(PathBuf);

impl Leftover {
    fn remove(&self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Drop for Leftover {
    fn drop(&mut self) {
        self.remove();
    }
}

fn create_dir(dir: &Path) -> Result<(), FetchError> {
    fs::create_dir_all(dir).map_err(|error| failed("could not create", dir, error))
}

fn failed(what: &str, path: &Path, error: io::Error) -> FetchError {
    FetchError::Failed(format!("{what} {}: {error}", path.display()))
}

/// The HTTPS client downloads go out with: the platform's roots, a status
/// that isn't 2xx answered rather than failed, and no overall deadline (a
/// model is hundreds of MB) but a minute at most without a byte.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into()
}

fn host(url: &str) -> &str {
    url.split("//")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(url)
}

/// Stream `pin` into `dest`, hashing on the way, and accept it only when
/// its size and SHA-256 are the pinned ones. Never reads past the pinned
/// size, so a server can't fill the disk.
fn download(
    pin: Pin<'_>,
    dest: &Path,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<(), FetchError> {
    use sha2::{Digest as _, Sha256};
    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }
    let url = pin.url;
    let mut response = agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| FetchError::Failed(format!("could not reach {}: {error}", host(url))))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(FetchError::Failed(format!(
            "{} answered HTTP {status} for {url}",
            host(url)
        )));
    }
    if let Some(length) = response.body().content_length()
        && length != pin.bytes
    {
        return Err(FetchError::Failed(format!(
            "{url} is {length} bytes, not the pinned {}",
            pin.bytes
        )));
    }
    let mut file =
        fs::File::create(dest).map_err(|error| failed("could not create", dest, error))?;
    let mut reader = response.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let read = reader
            .read(&mut buf)
            .map_err(|error| FetchError::Failed(format!("{url} stopped: {error}")))?;
        if read == 0 {
            break;
        }
        done += read as u64;
        // No length was given (or it lied): stop at the first byte past
        // the pin, saying how much came.
        if done > pin.bytes {
            return Err(FetchError::Failed(format!(
                "{url} sent at least {done} bytes, more than the pinned {}",
                pin.bytes
            )));
        }
        hasher.update(&buf[..read]);
        file.write_all(&buf[..read])
            .map_err(|error| failed("could not write", dest, error))?;
        progress(done, pin.bytes);
    }
    if done != pin.bytes {
        return Err(FetchError::Failed(format!(
            "{url} ended after {done} of {} bytes",
            pin.bytes
        )));
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != pin.sha256 {
        return Err(FetchError::Failed(format!(
            "{url} does not match its pinned SHA-256"
        )));
    }
    file.sync_all()
        .map_err(|error| failed("could not write", dest, error))
}

/// Whether an entry named `path` lands inside the folder it is unpacked in.
fn stays_inside(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        && path
            .components()
            .any(|part| matches!(part, Component::Normal(_)))
}

/// Whether a link to `target` only points down from where it is. A link
/// that climbs (`..`), even back inside, is refused: a chain of such links
/// could climb out without any one of them seeming to.
fn points_down(target: &Path) -> bool {
    !target.as_os_str().is_empty()
        && target
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// Unpack the `.tar.gz` at `archive` into `dest`, refusing absolute paths,
/// `..`, links that point anywhere but down, and entries that aren't files,
/// folders or links.
fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<(), String> {
    use tar::EntryType;
    let file = fs::File::open(archive)
        .map_err(|error| format!("could not open {}: {error}", archive.display()))?;
    // Only what the archive holds ends up there.
    Leftover(dest.to_path_buf()).remove();
    fs::create_dir_all(dest)
        .map_err(|error| format!("could not create {}: {error}", dest.display()))?;
    let unreadable = |error: io::Error| format!("the bundle is unreadable: {error}");
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in tar.entries().map_err(unreadable)? {
        let mut entry = entry.map_err(unreadable)?;
        let path = entry.path().map_err(unreadable)?.into_owned();
        let shown = path.display();
        if !stays_inside(&path) {
            return Err(format!("{shown} is outside the bundle"));
        }
        match entry.header().entry_type() {
            EntryType::Regular | EntryType::Directory => {}
            EntryType::Symlink => {
                let target = entry
                    .link_name()
                    .map_err(unreadable)?
                    .map(|target| target.into_owned())
                    .unwrap_or_default();
                if !points_down(&target) {
                    return Err(format!(
                        "{shown} links to {}, outside the bundle",
                        target.display()
                    ));
                }
            }
            _ => return Err(format!("{shown} is not a file, folder or link")),
        }
        // `unpack_in` checks again that the entry stays inside `dest`.
        match entry.unpack_in(dest) {
            Ok(true) => {}
            Ok(false) => return Err(format!("{shown} is outside the bundle")),
            Err(error) => return Err(format!("could not unpack {shown}: {error}")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    /// A fresh folder under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("gss-dictation-fetch-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Answer `times` requests on loopback with `body`; the URL and the
    /// number of requests answered.
    fn serve(body: Vec<u8>, times: usize) -> (String, JoinHandle<usize>) {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        serve_raw(head, body, times)
    }

    /// Answer `times` requests on loopback, each on its own thread, with
    /// `head` then `body`, then hang up; the URL and the number answered.
    fn serve_raw(head: String, body: Vec<u8>, times: usize) -> (String, JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut answering = Vec::new();
            for _ in 0..times {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                let (head, body) = (head.clone(), body.clone());
                answering.push(std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                    }
                    let mut stream = stream;
                    // The client may hang up early (a cancel, a refused size).
                    let _ = stream
                        .write_all(head.as_bytes())
                        .and_then(|()| stream.write_all(&body));
                }));
            }
            let answered = answering.len();
            for thread in answering {
                thread.join().unwrap();
            }
            answered
        });
        (url, server)
    }

    /// A model pinned to `body`.
    fn model_of(body: &[u8]) -> Model {
        Model {
            sha256: Box::leak(sha256(body).into_boxed_str()),
            bytes: body.len() as u64,
            ..MODELS[0]
        }
    }

    /// A progress callback that, on its first call, waits (at most 10 s)
    /// until `racers` callbacks made their first call too.
    fn meet(started: &std::sync::atomic::AtomicUsize, racers: usize) -> impl FnMut(u64, u64) {
        let mut first = true;
        move |_, _| {
            if std::mem::take(&mut first) {
                started.fetch_add(1, Ordering::SeqCst);
                let until = std::time::Instant::now() + Duration::from_secs(10);
                while started.load(Ordering::SeqCst) < racers && std::time::Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    enum Kind<'a> {
        File(&'a [u8]),
        Dir,
        Symlink(&'a str),
        Hardlink(&'a str),
        Device,
        Fifo,
    }

    /// A `.tar.gz` with these entries, names written as they are (the tar
    /// builder would refuse the hostile ones).
    fn tar_gz(entries: &[(&str, Kind<'_>)]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (name, kind) in entries {
            let mut header = tar::Header::new_gnu();
            if name.len() > 100 {
                // A GNU long name: an `L` entry holding it, then the entry.
                let mut long = tar::Header::new_gnu();
                long.as_old_mut().name[..13].copy_from_slice(b"././@LongLink");
                long.set_entry_type(tar::EntryType::GNULongName);
                long.set_size(name.len() as u64 + 1);
                long.set_mode(0o644);
                long.set_cksum();
                let mut data = name.as_bytes().to_vec();
                data.push(0);
                tar.append(&long, data.as_slice()).unwrap();
                header.as_old_mut().name[..100].copy_from_slice(&name.as_bytes()[..100]);
            } else {
                header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            }
            let (kind_byte, data, link): (tar::EntryType, &[u8], &str) = match kind {
                Kind::File(data) => (tar::EntryType::Regular, data, ""),
                Kind::Dir => (tar::EntryType::Directory, &[], ""),
                Kind::Symlink(target) => (tar::EntryType::Symlink, &[], target),
                Kind::Hardlink(target) => (tar::EntryType::Link, &[], target),
                Kind::Device => (tar::EntryType::Char, &[], ""),
                Kind::Fifo => (tar::EntryType::Fifo, &[], ""),
            };
            header.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
            header.set_entry_type(kind_byte);
            header.set_size(data.len() as u64);
            header.set_mode(if matches!(kind, Kind::Dir) {
                0o755
            } else {
                0o644
            });
            header.set_cksum();
            tar.append(&header, data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|read| {
                read.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn bundle(url: String, archive: &[u8]) -> NativeBundle {
        NativeBundle {
            lane: "test-lane",
            url: Box::leak(url.into_boxed_str()),
            sha256: Box::leak(sha256(archive).into_boxed_str()),
            bytes: archive.len() as u64,
            root: "transcribe-native-test-lane",
        }
    }

    fn good_bundle() -> Vec<u8> {
        tar_gz(&[
            ("transcribe-native-test-lane/", Kind::Dir),
            (
                "transcribe-native-test-lane/contract.json",
                Kind::File(b"{}"),
            ),
            (
                "transcribe-native-test-lane/libtranscribe.so",
                Kind::File(b"elf"),
            ),
            (
                "transcribe-native-test-lane/licenses/LICENSE",
                Kind::File(b"MIT"),
            ),
        ])
    }

    #[test]
    fn extracts_files_and_folders_from_a_tar_gz() {
        let scratch = Scratch::new("extract");
        let archive = scratch.0.join("a.tar.gz");
        fs::write(&archive, good_bundle()).unwrap();
        let out = scratch.0.join("out");
        extract_tar_gz(&archive, &out).unwrap();
        let root = out.join("transcribe-native-test-lane");
        assert_eq!(fs::read(root.join("contract.json")).unwrap(), b"{}");
        assert_eq!(fs::read(root.join("libtranscribe.so")).unwrap(), b"elf");
        assert_eq!(fs::read(root.join("licenses/LICENSE")).unwrap(), b"MIT");
    }

    /// A link that only points down, like a versioned library name, is kept.
    #[cfg(unix)]
    #[test]
    fn keeps_a_link_that_points_down() {
        let scratch = Scratch::new("link-down");
        let archive = scratch.0.join("a.tar.gz");
        fs::write(
            &archive,
            tar_gz(&[
                ("root/libx.so.0", Kind::File(b"lib")),
                ("root/libx.so", Kind::Symlink("libx.so.0")),
            ]),
        )
        .unwrap();
        let out = scratch.0.join("out");
        extract_tar_gz(&archive, &out).unwrap();
        assert_eq!(
            fs::read_link(out.join("root/libx.so")).unwrap(),
            Path::new("libx.so.0")
        );
        assert_eq!(fs::read(out.join("root/libx.so")).unwrap(), b"lib");
    }

    #[test]
    fn refuses_entries_that_escape() {
        let hostile = [
            (
                "dotdot",
                vec![("root/../../x", Kind::File(b"x"))],
                "root/../../x is outside the bundle",
            ),
            (
                "absolute",
                vec![("/tmp/gss-dictation-absolute", Kind::File(b"x"))],
                "/tmp/gss-dictation-absolute is outside the bundle",
            ),
            (
                "link-up",
                vec![("root/evil", Kind::Symlink("../../outside"))],
                "root/evil links to ../../outside, outside the bundle",
            ),
            (
                "link-absolute",
                vec![("root/evil", Kind::Symlink("/etc/passwd"))],
                "root/evil links to /etc/passwd, outside the bundle",
            ),
            (
                "link-sideways",
                vec![("root/a/evil", Kind::Symlink("../b"))],
                "root/a/evil links to ../b, outside the bundle",
            ),
            (
                "hardlink",
                vec![("root/evil", Kind::Hardlink("/etc/passwd"))],
                "root/evil is not a file, folder or link",
            ),
            // Even a hard link to a file inside: links are only symbolic.
            (
                "hardlink-inside",
                vec![
                    ("root/file", Kind::File(b"x")),
                    ("root/evil", Kind::Hardlink("root/file")),
                ],
                "root/evil is not a file, folder or link",
            ),
            (
                "device",
                vec![("root/evil", Kind::Device)],
                "root/evil is not a file, folder or link",
            ),
            (
                "fifo",
                vec![("root/evil", Kind::Fifo)],
                "root/evil is not a file, folder or link",
            ),
            // `..` past the old header's 100 bytes, in a GNU long name.
            (
                "long-dotdot",
                vec![(LONG_DOTDOT, Kind::File(b"x"))],
                long_dotdot_refusal(),
            ),
            // A chain of links: the first points down, the one it names
            // climbs out.
            (
                "link-chain",
                vec![
                    ("root/evil", Kind::Symlink("next")),
                    ("root/next", Kind::Symlink("../../outside")),
                ],
                "root/next links to ../../outside, outside the bundle",
            ),
            // Only the folder itself: nothing inside it.
            ("dot", vec![("./", Kind::Dir)], "./ is outside the bundle"),
        ];
        for (name, entries, said) in hostile {
            let scratch = Scratch::new(name);
            let archive = scratch.0.join("a.tar.gz");
            fs::write(&archive, tar_gz(&entries)).unwrap();
            let out = scratch.0.join("out");
            assert_eq!(
                extract_tar_gz(&archive, &out),
                Err(said.to_string()),
                "{name}"
            );
            assert!(!scratch.0.join("x").exists() && !scratch.0.join("outside").exists());
            assert!(!out.join("root/evil").exists(), "{name}");
            assert!(
                fs::symlink_metadata(out.join("root/next")).is_err(),
                "{name}"
            );
        }
        assert!(!Path::new("/tmp/gss-dictation-absolute").exists());
    }

    const LONG_DOTDOT: &str = "root/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/../../../x";

    fn long_dotdot_refusal() -> &'static str {
        Box::leak(format!("{LONG_DOTDOT} is outside the bundle").into_boxed_str())
    }

    /// A body that stops before its announced length leaves nothing.
    #[test]
    fn a_body_cut_short_leaves_nothing() {
        let scratch = Scratch::new("cut-short");
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 7) as u8).collect();
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n";
        let (url, server) = serve_raw(head.into(), body[..500].to_vec(), 1);
        let error = fetch_model(
            &scratch.0,
            &model_of(&body),
            &url,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        let FetchError::Failed(said) = error else {
            panic!("not a failure: {error:?}");
        };
        assert!(said.starts_with(&url), "{said}");
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            Vec::<String>::new()
        );
        server.join().unwrap();
    }

    /// A body with no length that runs past the pin is cut off there, and
    /// the message gives the pin and what was seen.
    #[test]
    fn a_body_with_no_length_past_the_pin_leaves_nothing() {
        let scratch = Scratch::new("no-length");
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 11) as u8).collect();
        let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
        let (url, server) = serve_raw(head.into(), body.clone(), 1);
        let error = fetch_model(
            &scratch.0,
            &model_of(&body[..1000]),
            &url,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        let FetchError::Failed(said) = error else {
            panic!("not a failure: {error:?}");
        };
        let seen = said
            .strip_prefix(&format!("{url} sent at least "))
            .and_then(|rest| rest.strip_suffix(" bytes, more than the pinned 1000"))
            .and_then(|seen| seen.parse::<u64>().ok())
            .unwrap_or_else(|| panic!("{said}"));
        assert!(seen > 1000, "{said}");
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            Vec::<String>::new()
        );
        server.join().unwrap();
    }

    #[test]
    fn a_cancel_during_a_bundle_leaves_nothing() {
        let scratch = Scratch::new("cancel-native");
        let archive = good_bundle();
        let (url, server) = serve(archive.clone(), 1);
        let bundle = bundle(url, &archive);
        let cancel = AtomicBool::new(false);
        let error = ensure_native(
            &scratch.0,
            &bundle,
            &mut |_, _| cancel.store(true, Ordering::Relaxed),
            &cancel,
        )
        .unwrap_err();
        assert_eq!(error, FetchError::Cancelled);
        assert_eq!(entries(&scratch.0.join("dictation")), Vec::<String>::new());
        server.join().unwrap();
    }

    /// What an interrupted run left (a short model, half downloads under
    /// the old name or another process's) is replaced or cleared.
    #[test]
    fn leftovers_of_an_interrupted_run_are_replaced() {
        let scratch = Scratch::new("stale");
        let body: Vec<u8> = (0..70_000u32).map(|i| (i % 5) as u8).collect();
        let model = model_of(&body);
        let archive = good_bundle();
        let (model_url, model_server) = serve(body.clone(), 1);
        let (native_url, native_server) = serve(archive.clone(), 1);
        let bundle = bundle(native_url, &archive);
        let models = scratch.0.join("dictation/models");
        fs::create_dir_all(&models).unwrap();
        let file = format!("{}.gguf", model.id);
        fs::write(models.join(&file), b"short").unwrap();
        fs::write(models.join(format!("{file}.partial")), b"old").unwrap();
        fs::write(models.join(format!("{file}.999999999-3.partial")), b"dead").unwrap();
        fs::write(models.join("notes.txt"), b"mine").unwrap();
        let dictation = scratch.0.join("dictation");
        fs::create_dir_all(dictation.join("native-0.6.0-test-lane.partial/x")).unwrap();
        fs::write(
            dictation.join("native-0.6.0-test-lane.tar.gz.999999999-1.partial"),
            b"dead",
        )
        .unwrap();

        let path = fetch_model(
            &scratch.0,
            &model,
            &model_url,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), body);
        assert_eq!(entries(&models), vec![file, "notes.txt".to_string()]);
        ensure_native(&scratch.0, &bundle, &mut |_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            entries(&dictation),
            vec!["models", "native-0.6.0-test-lane"]
        );
        model_server.join().unwrap();
        native_server.join().unwrap();
    }

    /// Two downloads of the same model, and of the same bundle, at once:
    /// both end with it whole and verified, and no temporary file is left.
    #[test]
    fn two_downloads_of_one_target_at_once_both_end_with_it_whole() {
        use std::sync::atomic::AtomicUsize;
        let scratch = Scratch::new("race");
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 241) as u8).collect();
        let model = model_of(&body);
        let archive = good_bundle();
        let (model_url, model_server) = serve(body.clone(), 2);
        let (native_url, native_server) = serve(archive.clone(), 2);
        let bundle = bundle(native_url, &archive);
        let (models_met, natives_met) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            let models: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        fetch_model(
                            &scratch.0,
                            &model,
                            &model_url,
                            &mut meet(&models_met, 2),
                            &AtomicBool::new(false),
                        )
                    })
                })
                .collect();
            let natives: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        ensure_native(
                            &scratch.0,
                            &bundle,
                            &mut meet(&natives_met, 2),
                            &AtomicBool::new(false),
                        )
                    })
                })
                .collect();
            for run in models {
                assert_eq!(run.join().unwrap(), Ok(model_path(&scratch.0, &model)));
            }
            for run in natives {
                assert_eq!(run.join().unwrap(), Ok(native_dir(&scratch.0, &bundle)));
            }
        });
        assert_eq!(model_server.join().unwrap(), 2);
        assert_eq!(native_server.join().unwrap(), 2);
        assert_eq!(fs::read(model_path(&scratch.0, &model)).unwrap(), body);
        let native = native_dir(&scratch.0, &bundle);
        assert_eq!(fs::read(native.join("libtranscribe.so")).unwrap(), b"elf");
        assert_eq!(
            entries(&native),
            vec!["contract.json", "libtranscribe.so", "licenses"]
        );
        assert_eq!(
            entries(&scratch.0.join("dictation")),
            vec!["models", "native-0.6.0-test-lane"]
        );
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            vec![format!("{}.gguf", model.id)]
        );
    }

    /// Only temporary names carrying this run's tag are live: one with
    /// this process's pid but another run's tag (a restarted server that
    /// got the same pid), or the old pid-only form, is stale.
    #[test]
    fn temporaries_without_this_runs_tag_are_stale() {
        let scratch = Scratch::new("nonce");
        let dir = scratch.0.join("models");
        fs::create_dir_all(&dir).unwrap();
        let name = "m.gguf";
        let pid = std::process::id();
        let live = temp_name(name);
        assert!(
            !live.ends_with(&format!(".{}-0.partial", std::process::id())),
            "{live}"
        );
        for stale in [
            format!("{name}.{pid}-0.partial"),
            format!("{name}.{pid}x1-0.partial"),
            format!("{name}.partial"),
            format!("{name}.junk.partial"),
        ] {
            fs::write(dir.join(&stale), b"old").unwrap();
        }
        fs::create_dir_all(dir.join(format!("{name}.{pid}-7.partial/x"))).unwrap();
        fs::write(dir.join(&live), b"downloading").unwrap();
        fs::write(dir.join("other.gguf.1-1.partial"), b"not ours to judge").unwrap();
        clear_stale(&dir, name);
        assert_eq!(
            entries(&dir),
            vec![live, "other.gguf.1-1.partial".to_string()]
        );
    }

    /// What a folder held before is gone once a bundle is unpacked in it.
    #[test]
    fn an_unpack_folder_starts_empty() {
        let scratch = Scratch::new("fresh");
        let archive = scratch.0.join("a.tar.gz");
        fs::write(&archive, good_bundle()).unwrap();
        let out = scratch.0.join("out");
        fs::create_dir_all(out.join("transcribe-native-test-lane")).unwrap();
        fs::write(out.join("transcribe-native-test-lane/stale.so"), b"x").unwrap();
        fs::write(out.join("junk"), b"x").unwrap();
        extract_tar_gz(&archive, &out).unwrap();
        assert_eq!(entries(&out), vec!["transcribe-native-test-lane"]);
        assert_eq!(
            entries(&out.join("transcribe-native-test-lane")),
            vec!["contract.json", "libtranscribe.so", "licenses"]
        );
    }

    /// A bundle folder left without its `contract.json` (an unpack cut
    /// short by hand, a damaged disk) is replaced, not a failure for ever.
    #[test]
    fn a_bundle_folder_without_its_contract_is_replaced() {
        let scratch = Scratch::new("repair");
        let archive = good_bundle();
        let (url, server) = serve(archive.clone(), 1);
        let bundle = bundle(url, &archive);
        let target = native_dir(&scratch.0, &bundle);
        fs::create_dir_all(target.join("licenses")).unwrap();
        fs::write(target.join("libtranscribe.so"), b"half").unwrap();
        let dir =
            ensure_native(&scratch.0, &bundle, &mut |_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(dir, target);
        assert_eq!(fs::read(dir.join("libtranscribe.so")).unwrap(), b"elf");
        assert!(is_unpacked(&dir));
        assert_eq!(
            entries(&scratch.0.join("dictation")),
            vec!["native-0.6.0-test-lane"]
        );
        assert_eq!(server.join().unwrap(), 1);
    }

    #[test]
    fn a_verified_bundle_is_unpacked_into_its_folder_once() {
        let scratch = Scratch::new("native");
        let archive = good_bundle();
        let (url, server) = serve(archive.clone(), 1);
        let bundle = bundle(url, &archive);
        let mut seen = Vec::new();
        let dir = ensure_native(
            &scratch.0,
            &bundle,
            &mut |done, total| seen.push((done, total)),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(dir, scratch.0.join("dictation/native-0.6.0-test-lane"));
        assert_eq!(native_dir(&scratch.0, &bundle), dir);
        assert_eq!(fs::read(dir.join("contract.json")).unwrap(), b"{}");
        assert_eq!(fs::read(dir.join("libtranscribe.so")).unwrap(), b"elf");
        assert_eq!(seen.last(), Some(&(bundle.bytes, bundle.bytes)));
        assert!(seen.windows(2).all(|pair| pair[0].0 < pair[1].0));
        // Only the bundle's folder is left: no archive, no `.partial`.
        assert_eq!(
            entries(&scratch.0.join("dictation")),
            vec!["native-0.6.0-test-lane"]
        );
        assert_eq!(server.join().unwrap(), 1);
        // Already there: nothing is downloaded again (nobody is listening).
        let mut called = false;
        let again = ensure_native(
            &scratch.0,
            &bundle,
            &mut |_, _| called = true,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(again, dir);
        assert!(!called);
    }

    #[test]
    fn a_bundle_without_its_folder_is_refused() {
        let scratch = Scratch::new("native-layout");
        let archive = tar_gz(&[("other/contract.json", Kind::File(b"{}"))]);
        let (url, server) = serve(archive.clone(), 1);
        let bundle = bundle(url, &archive);
        let error = ensure_native(&scratch.0, &bundle, &mut |_, _| {}, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(
            error,
            FetchError::Failed(
                "the transcribe.cpp bundle has no transcribe-native-test-lane folder".into()
            )
        );
        assert_eq!(entries(&scratch.0.join("dictation")), Vec::<String>::new());
        server.join().unwrap();

        // Its folder without the contract that marks a whole bundle.
        let archive = tar_gz(&[(
            "transcribe-native-test-lane/libtranscribe.so",
            Kind::File(b"elf"),
        )]);
        let (url, server) = serve(archive.clone(), 1);
        let no_contract = self::bundle(url, &archive);
        let error = ensure_native(
            &scratch.0,
            &no_contract,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(
            error,
            FetchError::Failed("the transcribe.cpp bundle has no contract.json".into())
        );
        assert_eq!(entries(&scratch.0.join("dictation")), Vec::<String>::new());
        server.join().unwrap();
    }

    #[test]
    fn a_digest_mismatch_leaves_nothing() {
        let scratch = Scratch::new("mismatch");
        let archive = good_bundle();
        let (url, server) = serve(archive.clone(), 2);
        let mut bundle = bundle(url.clone(), &archive);
        bundle.sha256 = "0000000000000000000000000000000000000000000000000000000000000000";
        let error = ensure_native(&scratch.0, &bundle, &mut |_, _| {}, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(
            error,
            FetchError::Failed(format!("{url} does not match its pinned SHA-256"))
        );
        assert_eq!(entries(&scratch.0.join("dictation")), Vec::<String>::new());

        let model = Model {
            sha256: bundle.sha256,
            bytes: archive.len() as u64,
            ..MODELS[0]
        };
        let error = fetch_model(
            &scratch.0,
            &model,
            &url,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(
            error,
            FetchError::Failed(format!("{url} does not match its pinned SHA-256"))
        );
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            Vec::<String>::new()
        );
        assert_eq!(server.join().unwrap(), 2);
    }

    /// A server sending another size than the pin is refused before
    /// anything is kept.
    #[test]
    fn a_size_other_than_the_pin_leaves_nothing() {
        let scratch = Scratch::new("size");
        let body = vec![7u8; 1000];
        let (url, server) = serve(body.clone(), 1);
        let model = Model {
            sha256: Box::leak(sha256(&body).into_boxed_str()),
            bytes: 999,
            ..MODELS[0]
        };
        let error = fetch_model(
            &scratch.0,
            &model,
            &url,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(
            error,
            FetchError::Failed(format!("{url} is 1000 bytes, not the pinned 999"))
        );
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            Vec::<String>::new()
        );
        server.join().unwrap();
    }

    #[test]
    fn a_cancel_leaves_nothing() {
        let scratch = Scratch::new("cancel");
        let body: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
        let (url, server) = serve(body.clone(), 1);
        let model = Model {
            sha256: Box::leak(sha256(&body).into_boxed_str()),
            bytes: body.len() as u64,
            ..MODELS[0]
        };
        let cancel = AtomicBool::new(false);
        let error = fetch_model(
            &scratch.0,
            &model,
            &url,
            &mut |_, _| cancel.store(true, Ordering::Relaxed),
            &cancel,
        )
        .unwrap_err();
        assert_eq!(error, FetchError::Cancelled);
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            Vec::<String>::new()
        );
        server.join().unwrap();
    }

    #[test]
    fn a_verified_model_is_kept_listed_and_deleted() {
        let scratch = Scratch::new("model");
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 13) as u8).collect();
        let (url, server) = serve(body.clone(), 1);
        let model = Model {
            sha256: Box::leak(sha256(&body).into_boxed_str()),
            bytes: body.len() as u64,
            ..MODELS[0]
        };
        let mut last = None;
        let path = fetch_model(
            &scratch.0,
            &model,
            &url,
            &mut |done, total| last = Some((done, total)),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(path, model_path(&scratch.0, &model));
        assert_eq!(
            path,
            scratch
                .0
                .join("dictation/models/cohere-transcribe-2.0-nano-q8_0.gguf")
        );
        assert_eq!(fs::read(&path).unwrap(), body);
        assert_eq!(last, Some((model.bytes, model.bytes)));
        assert_eq!(
            entries(&scratch.0.join("dictation/models")),
            vec!["cohere-transcribe-2.0-nano-q8_0.gguf"]
        );
        server.join().unwrap();
        // Already kept: not downloaded again.
        let again = fetch_model(
            &scratch.0,
            &model,
            &url,
            &mut |_, _| panic!("downloaded again"),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(again, path);
    }

    /// Only complete catalog models count; deleting takes the file and any
    /// half-finished download of it, and refuses ids the catalog lacks.
    #[test]
    fn installed_lists_complete_catalog_models_and_delete_removes_them() {
        let scratch = Scratch::new("installed");
        let models = scratch.0.join("dictation/models");
        assert_eq!(installed_models(&scratch.0), Vec::<&Model>::new());
        fs::create_dir_all(&models).unwrap();
        let base = catalog::model("whisper-base-q5_k_m").unwrap();
        let small = catalog::model("whisper-small-q5_k_m").unwrap();
        // A complete file (sparse, the pinned size) and a short one.
        fs::File::create(model_path(&scratch.0, base))
            .unwrap()
            .set_len(base.bytes)
            .unwrap();
        fs::write(model_path(&scratch.0, small), b"short").unwrap();
        fs::write(models.join("whisper-small-q5_k_m.gguf.partial"), b"half").unwrap();
        fs::write(models.join("stranger.gguf"), b"?").unwrap();
        assert_eq!(installed_models(&scratch.0), vec![base]);

        assert_eq!(delete_model(&scratch.0, "whisper-base-q5_k_m"), Ok(true));
        assert_eq!(installed_models(&scratch.0), Vec::<&Model>::new());
        assert_eq!(delete_model(&scratch.0, "whisper-base-q5_k_m"), Ok(false));
        assert_eq!(delete_model(&scratch.0, "whisper-small-q5_k_m"), Ok(true));
        assert_eq!(
            delete_model(&scratch.0, "../stranger"),
            Err("../stranger is not a dictation model".to_string())
        );
        assert_eq!(entries(&models), vec!["stranger.gguf"]);
    }
}
