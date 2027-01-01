//! The external player's cover pictures. Each address is downloaded once,
//! off the UI thread, and kept as a small PNG in `<data dir>/covers/`, named
//! by the address's SHA-256; the oldest go past [`KEPT`]. Only PNG, JPEG and
//! WebP pictures within [`MAX_BYTES`], at least [`MIN_SIDE`] px a side and no
//! more than [`MAX_ASPECT`] to 1 are taken; anything else leaves the note
//! icon in place, and so does a failed download, tried [`RETRIES`] more times.

use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest as _, Sha256};

/// The side of a stored cover: the 36 px tile at 150 % on a 2× screen.
const SIDE: u32 = 112;
/// A download larger than this is not a cover.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// The shortest side and the longest shape a cover may have: cropping a
/// thinner or smaller one to a square would first scale it to a huge picture.
const MIN_SIDE: u32 = 16;
const MAX_ASPECT: u32 = 4;
/// An unfinished write this old is left over from a failed one.
const STALE: Duration = Duration::from_secs(10 * 60);
/// Covers kept on disk (some 15 MB at most).
const KEPT: usize = 300;

/// Lookups running at once.
const PARALLEL: usize = 4;
/// Addresses remembered in memory before starting over.
const REMEMBERED: usize = 1000;

enum Cover {
    /// Waiting for a download, after this many failed ones.
    Pending(u8),
    /// The download failed this many times; not again before `at`.
    Retry {
        failed: u8,
        at: Instant,
    },
    Ready(Arc<Path>),
    Missing,
}

/// How a lookup ended.
pub(super) enum Fetched {
    Ready(PathBuf),
    /// What the address holds is not a cover.
    Refused,
    /// It could not be downloaded.
    Failed,
}

/// How long a failed download waits before the next try, and how many more
/// tries it gets.
const RETRY_AFTER: Duration = Duration::from_secs(30);
const RETRIES: u8 = 2;

/// The covers one connection has asked for.
#[derive(Default)]
pub(super) struct Covers {
    known: HashMap<String, Cover>,
    queue: VecDeque<String>,
    running: usize,
    owner: Arc<()>,
}

impl Covers {
    /// The cover of `url`, once it is on disk.
    pub(super) fn get(&self, url: Option<&str>) -> Option<Arc<Path>> {
        match self.known.get(url?)? {
            Cover::Ready(path) => Some(path.clone()),
            Cover::Pending(_) | Cover::Retry { .. } | Cover::Missing => None,
        }
    }

    /// Want these covers, nearest first: the ones not asked about yet go
    /// before whatever was still waiting. So do failed ones whose pause is
    /// over at `now`, and ready ones whose file is gone.
    pub(super) fn want<'a>(&mut self, urls: impl IntoIterator<Item = &'a str>, now: Instant) {
        if self.known.len() > REMEMBERED {
            // The failed ones stay: their tries are counted.
            self.known
                .retain(|_, cover| matches!(cover, Cover::Pending(_) | Cover::Retry { .. }));
        }
        let mut first = 0;
        for url in urls {
            let failed = match self.known.get(url) {
                None => 0,
                // Pruned since, by this window or another.
                Some(Cover::Ready(path)) if !path.exists() => 0,
                Some(&Cover::Retry { failed, at }) if now >= at => failed,
                Some(_) => continue,
            };
            self.known.insert(url.to_string(), Cover::Pending(failed));
            self.queue.insert(first, url.to_string());
            first += 1;
        }
    }

    /// Tells these covers' fetches from another connection's.
    pub(super) fn owner(&self) -> Arc<()> {
        self.owner.clone()
    }

    /// [`Self::done`] for a fetch begun by `owner`; `None` when it was another
    /// connection's, which says nothing here.
    pub(super) fn finish(
        &mut self,
        owner: &Arc<()>,
        url: String,
        fetched: Fetched,
        now: Instant,
    ) -> Option<Option<Duration>> {
        if !Arc::ptr_eq(&self.owner, owner) {
            return None;
        }
        Some(self.done(url, fetched, now))
    }

    /// The next one to fetch, while fewer than [`PARALLEL`] run.
    pub(super) fn next(&mut self) -> Option<String> {
        if self.running >= PARALLEL {
            return None;
        }
        let url = self.queue.pop_front()?;
        self.running += 1;
        Some(url)
    }

    /// The fetch of `url` ended. When it is to be tried again, how long to
    /// wait before wanting it.
    pub(super) fn done(&mut self, url: String, fetched: Fetched, now: Instant) -> Option<Duration> {
        self.running -= 1;
        let failed = match self.known.get(&url) {
            Some(&Cover::Pending(failed)) => failed,
            _ => 0,
        };
        let cover = match fetched {
            Fetched::Ready(path) => Cover::Ready(path.into()),
            Fetched::Failed if failed < RETRIES => Cover::Retry {
                failed: failed + 1,
                at: now + RETRY_AFTER,
            },
            Fetched::Refused | Fetched::Failed => Cover::Missing,
        };
        let wait = matches!(cover, Cover::Retry { .. }).then_some(RETRY_AFTER);
        self.known.insert(url, cover);
        wait
    }
}

/// The covers to want at once: the search's, then the queue's, no more than
/// the cache keeps. Past that each download would delete another wanted one,
/// to be fetched again without end; the search's last ones are left out.
pub(super) fn wanted<'a>(
    found: impl IntoIterator<Item = &'a str>,
    queue: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = &'a str> {
    let queue: Vec<&str> = queue.into_iter().collect();
    let room = KEPT.saturating_sub(queue.len());
    found.into_iter().take(room).chain(queue)
}

/// The cover of `url` from the disk, else from the network. Blocking.
pub(super) fn fetch(url: &str) -> Fetched {
    let Some(dir) = crate::shared::data_dir::app().map(|dir| dir.join("covers")) else {
        return Fetched::Refused;
    };
    if let Some(path) = cached(&dir, url) {
        return Fetched::Ready(path);
    }
    let agent: ureq::Agent = crate::shared::http::config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let download = || -> Option<Vec<u8>> {
        let response = agent.get(url).call().ok()?;
        let mut bytes = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(bytes)
    };
    match download() {
        Some(bytes) => store(&dir, url, &bytes, KEPT).map_or(Fetched::Refused, Fetched::Ready),
        None => Fetched::Failed,
    }
}

fn file(dir: &Path, url: &str) -> PathBuf {
    let hash: String = Sha256::digest(url.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    dir.join(format!("{hash}.png"))
}

fn cached(dir: &Path, url: &str) -> Option<PathBuf> {
    Some(file(dir, url)).filter(|path| path.is_file())
}

/// Check `bytes` are a picture ♪ takes, and keep them in `dir` as the cover
/// of `url`, dropping the oldest past `kept`.
fn store(dir: &Path, url: &str, bytes: &[u8], kept: usize) -> Option<PathBuf> {
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return None;
    }
    // A small file can claim a huge picture.
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let short = image.width().min(image.height());
    if short < MIN_SIDE || image.width().max(image.height()) > short * MAX_ASPECT {
        return None;
    }
    let image = image.resize_to_fill(SIDE, SIDE, FilterType::Lanczos3);
    std::fs::create_dir_all(dir).ok()?;
    let path = file(dir, url);
    // Through a file of its own, so a half-written one is never read.
    static WRITES: AtomicU32 = AtomicU32::new(0);
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    image.save_with_format(&tmp, ImageFormat::Png).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    prune(dir, kept);
    Some(path)
}

/// Delete the oldest covers past `kept`, and the unfinished writes older
/// than [`STALE`].
fn prune(dir: &Path, kept: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut covers: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if path.extension().is_some_and(|ext| ext == "png") {
            covers.push((modified, path));
        } else if path.extension().is_some_and(|ext| ext == "tmp")
            && modified.elapsed().is_ok_and(|age| age > STALE)
        {
            let _ = std::fs::remove_file(path);
        }
    }
    let extra = covers.len().saturating_sub(kept);
    covers.sort();
    for (_, path) in covers.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use image::DynamicImage;

    use super::*;

    fn picture(format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(40, 20)
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gentle-covers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn keeps_a_png_jpeg_or_webp_as_a_small_square() {
        let dir = scratch("formats");
        for (n, format) in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP]
            .into_iter()
            .enumerate()
        {
            let url = format!("https://img.test/{n}");
            let path = store(&dir, &url, &picture(format), 10).expect("kept");
            let stored = image::open(&path).unwrap();
            assert_eq!((stored.width(), stored.height()), (SIDE, SIDE));
            assert_eq!(cached(&dir, &url), Some(path));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn anything_else_is_not_a_cover() {
        let dir = scratch("refused");
        let cut = picture(ImageFormat::Png)[..20].to_vec();
        for bytes in [
            Vec::new(),
            b"<html>not found</html>".to_vec(),
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            picture(ImageFormat::Bmp),
            cut,
        ] {
            assert_eq!(store(&dir, "https://img.test/a", &bytes, 10), None);
        }
        assert_eq!(cached(&dir, "https://img.test/a"), None);
        assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oversized_file_or_picture_is_not_a_cover() {
        let dir = scratch("limits");
        let mut wide = Cursor::new(Vec::new());
        // Its shape is fine: only the size limit refuses it.
        DynamicImage::new_luma8(4097, 1100)
            .write_to(&mut wide, ImageFormat::Png)
            .unwrap();
        let mut long = picture(ImageFormat::Png);
        long.resize(MAX_BYTES as usize + 1, 0);
        for bytes in [wide.into_inner(), long] {
            assert_eq!(store(&dir, "https://img.test/a", &bytes, 10), None);
        }
        assert!(!dir.exists());
    }

    #[test]
    fn a_very_thin_or_tiny_picture_is_not_a_cover() {
        let dir = scratch("shapes");
        let sized = |width, height| {
            let mut bytes = Cursor::new(Vec::new());
            DynamicImage::new_luma8(width, height)
                .write_to(&mut bytes, ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        for (width, height) in [(1, 4096), (4096, 1), (65, 16), (16, 65), (15, 15)] {
            let stored = store(&dir, "https://img.test/a", &sized(width, height), 10);
            assert_eq!(stored, None, "{width}x{height}");
        }
        assert!(!dir.exists());
        for (width, height) in [(64, 16), (16, 64), (16, 16)] {
            let stored = store(&dir, "https://img.test/a", &sized(width, height), 10);
            assert!(stored.is_some(), "{width}x{height}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_download_is_tried_twice_more_after_a_pause() {
        let url = "https://img.test/a";
        let start = Instant::now();
        let mut covers = Covers::default();
        covers.want([url], start);
        let mut now = start;
        for retry in [true, true, false] {
            assert_eq!(covers.next().as_deref(), Some(url));
            let wait = covers.done(url.to_string(), Fetched::Failed, now);
            assert_eq!(wait, retry.then_some(RETRY_AFTER));
            // Not before the pause is over.
            covers.want([url], now + RETRY_AFTER - Duration::from_millis(1));
            assert_eq!(covers.next(), None);
            now += RETRY_AFTER;
            covers.want([url], now);
        }
        assert_eq!(covers.next(), None);
    }

    #[test]
    fn an_evicted_cover_is_fetched_again() {
        let dir = scratch("evicted");
        std::fs::create_dir_all(&dir).unwrap();
        let (url, path) = ("https://img.test/a", dir.join("a.png"));
        std::fs::write(&path, b"x").unwrap();
        let now = Instant::now();
        let mut covers = Covers::default();
        covers.want([url], now);
        covers.next();
        covers.done(url.to_string(), Fetched::Ready(path.clone()), now);
        covers.want([url], now);
        assert_eq!(covers.next(), None);
        std::fs::remove_file(&path).unwrap();
        covers.want([url], now);
        assert_eq!(covers.get(Some(url)), None);
        assert_eq!(covers.next().as_deref(), Some(url));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn more_covers_than_the_cache_keeps_still_stop_downloading() {
        let dir = scratch("settles");
        std::fs::create_dir_all(&dir).unwrap();
        let urls: Vec<String> = (0..KEPT + 20)
            .map(|n| format!("https://img.test/{n}"))
            .collect();
        let (queue, found) = urls.split_at(10);
        let now = Instant::now();
        let mut covers = Covers::default();
        let mut downloads = 0;
        loop {
            let found = found.iter().map(String::as_str);
            let queue = queue.iter().map(String::as_str);
            covers.want(wanted(found, queue), now);
            let Some(url) = covers.next() else { break };
            downloads += 1;
            assert!(downloads <= KEPT, "downloads do not stop");
            let path = file(&dir, &url);
            std::fs::write(&path, b"x").unwrap();
            prune(&dir, KEPT);
            covers.done(url, Fetched::Ready(path), now);
        }
        // The queue's are not crowded out by the search's.
        assert!(queue.iter().all(|url| covers.get(Some(url)).is_some()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_replaced_connections_download_says_nothing() {
        let url = "https://img.test/a";
        let now = Instant::now();
        let (mut old, mut new) = (Covers::default(), Covers::default());
        for covers in [&mut old, &mut new] {
            covers.want([url], now);
            covers.next();
        }
        let stale = new.finish(&old.owner(), url.to_string(), Fetched::Failed, now);
        assert_eq!(stale, None);
        let path = PathBuf::from("cover.png");
        let own = new.owner();
        let done = new.finish(&own, url.to_string(), Fetched::Ready(path.clone()), now);
        assert_eq!(done, Some(None));
        assert_eq!(new.get(Some(url)).as_deref(), Some(path.as_path()));
    }

    #[test]
    fn a_picture_that_is_not_a_cover_is_not_fetched_again() {
        let url = "https://img.test/a";
        let now = Instant::now();
        let mut covers = Covers::default();
        covers.want([url], now);
        covers.next();
        assert_eq!(covers.done(url.to_string(), Fetched::Refused, now), None);
        covers.want([url], now + RETRY_AFTER);
        assert_eq!(covers.next(), None);
    }

    #[test]
    fn pruning_removes_old_unfinished_writes() {
        let dir = scratch("tmp");
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("a.1-0.tmp"), dir.join("b.1-1.tmp"));
        std::fs::write(&old, b"x").unwrap();
        std::fs::write(&new, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        prune(&dir, 10);
        // A recent one may still be being written.
        assert_eq!((old.exists(), new.exists()), (false, true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_cache_keeps_only_the_newest() {
        let dir = scratch("bounded");
        let png = picture(ImageFormat::Png);
        for n in 0..5 {
            store(&dir, &format!("https://img.test/{n}"), &png, 3).expect("kept");
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let kept: Vec<bool> = (0..5)
            .map(|n| cached(&dir, &format!("https://img.test/{n}")).is_some())
            .collect();
        assert_eq!(kept, [false, false, true, true, true]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
