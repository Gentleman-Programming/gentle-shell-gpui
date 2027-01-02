//! The file links of the visible rows: each path a logical line names,
//! cut from the line's text and kept when it exists on disk, with the
//! cells it is drawn on and where a click opens it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

use gentle_core::markdown::paths;
use gentle_core::system_open::safe_to_open;
use rio_vt::ansi::graphics::KITTY_PLACEHOLDER;
use rio_vt::crosswords::grid::row::Row;
use rio_vt::crosswords::pos::Line;
use rio_vt::crosswords::square::{Hyperlink, Square, Wide};
use rio_vt::crosswords::style::StyleFlags;
use rio_vt::crosswords::{Crosswords, Mode};

use super::Listener;
use super::card::{LogicalLine, Shown, link_key, link_lines, runs};

/// S11 (orca-hyperlinks T8; Orca's `terminal-path-exists-cache.ts`): how
/// long a miss stands: a file made after a miss is a link at the first scan
/// after this.
const MISS_TTL: Duration = Duration::from_secs(10);
/// PR #1310, round 4: how long a hit stands: a file gone since the scan
/// stops being a link at the first scan after this.
const HIT_TTL: Duration = Duration::from_secs(60);
/// S11: the answers kept at most, as Orca's cache keeps them: over it, the
/// least recently read or written goes first.
const MAX_SEEN: usize = 1024;
/// S3 (PR #1310, round 2): how many rows a hard wrap joins a path over at
/// most. Each row joined is a candidate asked of the disk, so a frame's
/// candidates stay bounded by its rows, not by their squares.
const MAX_JOINED_ROWS: usize = 4;

/// What the disk said of a candidate: where it points, whether it is
/// a folder, and whether the system's opener may have it ([`opens`]).
type Found = (PathBuf, Option<u32>, bool, bool);

/// The disk's answer about a candidate, and when it was asked: how long
/// it stands is its own, a hit's longer than a miss's.
#[derive(Clone, Debug)]
struct Answer {
    found: Option<Found>,
    asked: Instant,
    /// The last read or write that touched it: at the cap, the least goes.
    touched: u64,
}

impl Answer {
    /// Whether the answer stands at `now` (S11): a hit for `HIT_TTL`,
    /// a miss for `MISS_TTL`, after it was asked.
    fn stands(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.asked) < self.ttl()
    }

    /// How long the answer stands after it was asked.
    fn ttl(&self) -> Duration {
        if self.found.is_some() {
            HIT_TTL
        } else {
            MISS_TTL
        }
    }
}

/// The disk's answers about the candidates the frames named (S11; Orca's
/// `terminal-path-exists-cache.ts`), per folder set. A pane's defers: a
/// candidate without a standing answer goes into one batch per scan, asked
/// off the UI thread by [`ask`], and is no link until its answers are
/// stored. One made for a frame without an executor (a test's) asks on
/// the calling thread instead.
pub(super) struct Seen {
    answers: HashMap<String, Answer>,
    /// The time of the scan reading the answers.
    now: Instant,
    /// The candidates of the batches asked off the thread, not yet answered.
    in_flight: HashSet<String>,
    /// The candidates the scan so far found no standing answer for.
    missing: Vec<String>,
    /// The candidates the scan so far asked the disk about, hit or miss
    /// (S24 of PR #1310): their answers stay past the cap, so a viewport
    /// with more candidates than the cache keeps settles after one batch.
    scan: HashSet<String>,
    /// Whether the disk is asked on the calling thread.
    blocking: bool,
    touched: u64,
}

impl Default for Seen {
    /// A pane's cache: the disk is asked off the UI thread.
    fn default() -> Self {
        Self {
            answers: HashMap::new(),
            now: Instant::now(),
            in_flight: HashSet::new(),
            missing: Vec::new(),
            scan: HashSet::new(),
            blocking: false,
            touched: 0,
        }
    }
}

impl Seen {
    /// A cache that asks the disk on the calling thread: for a frame built
    /// without an executor, as a test's is.
    #[cfg(test)]
    fn blocking() -> Self {
        Self {
            blocking: true,
            ..Self::default()
        }
    }

    /// A new folder set names other paths (S11): no answer stands, and
    /// no batch is in flight.
    fn clear(&mut self) {
        self.answers.clear();
        self.in_flight.clear();
        self.missing.clear();
        self.scan.clear();
    }

    /// A scan reading the answers starts at `now`.
    fn at(&mut self, now: Instant) -> &mut Self {
        self.now = now;
        self.missing.clear();
        self.scan.clear();
        self
    }

    /// The disk's answer about `key` that stands, or `None` when there is
    /// none: then the candidate is asked, on the calling thread, or in the
    /// batch of this scan (S11). A read counts as a touch, as a write does.
    fn answer(&mut self, key: String, folders: &[PathBuf], home: Option<&Path>) -> Option<Found> {
        self.touched += 1;
        let known = self
            .answers
            .get_mut(&key)
            .map(|answer| {
                answer.touched = self.touched;
                answer.clone()
            })
            .filter(|answer| answer.stands(self.now));
        if let Some(found) = known.map(|answer| answer.found) {
            self.scan.insert(key);
            return found;
        }
        // An answer that no longer stands is no answer: one whose time
        // is up is asked again, and until then stands for no expiry.
        self.answers.remove(&key);
        if self.blocking {
            self.scan.insert(key.clone());
            let found = probe_key(&key, folders, home);
            self.keep(key, found.clone());
            return found;
        }
        // S3 (PR #1310, round 2): a candidate named already by this scan
        // without a standing answer is in the scan's batch: `scan` says so
        // by key, and so does `in_flight`. One in flight from
        // by key. One in flight from an earlier batch is asked by neither.
        if self.scan.insert(key.clone()) && !self.in_flight.contains(&key) {
            self.missing.push(key);
        }
        None
    }

    /// The candidates the scan waits for, one batch (S11; Orca's
    /// `terminal-path-existence-batch.ts`): each once, and none still in
    /// flight from an earlier batch.
    fn batch(&mut self) -> Vec<String> {
        let batch = std::mem::take(&mut self.missing);
        self.in_flight.extend(batch.iter().cloned());
        batch
    }

    /// When the earliest answer the last scan reads stops standing (S2; S1
    /// of PR #1310, round 2: one it does not read, scrolled out of view,
    /// sets no deadline), or `None` without one: the next frame after it
    /// reads the rows again.
    fn next_expiry(&self) -> Option<Instant> {
        self.answers
            .iter()
            .filter(|(key, _)| self.scan.contains(*key))
            .map(|(_, answer)| answer.asked + answer.ttl())
            .min()
    }

    /// The answers of a batch, asked at `now`: each under its candidate.
    /// A candidate no batch of this folder set asked (one a visit before
    /// the pane left and came back asked, S3) is dropped before it touches
    /// the answers or the in-flight entries: it cannot replace a newer one.
    fn store(&mut self, answers: Vec<(String, Option<Found>)>, now: Instant) {
        for (key, found) in answers {
            if !self.in_flight.remove(&key) {
                continue;
            }
            self.keep_at(key, found, now);
        }
    }

    fn keep(&mut self, key: String, found: Option<Found>) {
        self.keep_at(key, found, self.now);
    }

    /// An answer goes in as the most recently touched; over the cap, the
    /// least recently touched goes out (S11, Orca's LRU).
    fn keep_at(&mut self, key: String, found: Option<Found>, now: Instant) {
        self.touched += 1;
        self.answers.insert(
            key,
            Answer {
                found,
                asked: now,
                touched: self.touched,
            },
        );
        // S24 (PR #1310): an answer the scan named stays past the cap, or
        // the frame after would ask for it again without end; of the others
        // the least recently touched goes.
        if self.answers.len() > MAX_SEEN
            && let Some(oldest) = self
                .answers
                .iter()
                .filter(|(key, _)| !self.scan.contains(*key))
                .min_by_key(|(_, answer)| answer.touched)
                .map(|(key, _)| key.clone())
        {
            self.answers.remove(&oldest);
        }
    }
}

/// A path the visible rows name, and the cells they draw it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkSpan {
    pub(super) path: PathBuf,
    pub(super) line: Option<u32>,
    pub(super) dir: bool,
    /// S16 (PR #1310, round 3): whether the system's opener may have it,
    /// as the disk said it when the link was read: the menu is built from
    /// it, and a choice is checked again when made.
    pub(super) system: bool,
    /// PR #1310, round 5 (S2, S5): a web address, for a link the text or a
    /// program's OSC 8 link names: then `path` is empty and the disk was
    /// not asked.
    pub(super) web: Option<String>,
    /// A run per row, `(row, first column, cells)`: across a soft wrap too.
    pub(super) parts: Vec<(usize, usize, usize)>,
}

/// Where a click on a link opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// A web page, in the system's browser.
    System(PathBuf),
    /// A folder, shown in the file manager.
    Reveal(PathBuf),
    /// A file, in the app's viewer, at its line.
    Viewer { path: PathBuf, line: Option<u32> },
    /// PR #1310, round 5: a web address, in the browser when its scheme is
    /// `http` or `https`.
    Web(String),
}

impl LinkSpan {
    /// S6: a web page in the browser, a folder in the file manager, any
    /// other file in the viewer.
    pub(super) fn target(&self) -> Target {
        if let Some(url) = &self.web {
            return Target::Web(url.clone());
        }
        if self.dir {
            Target::Reveal(self.path.clone())
        } else if is_web_page(&self.path) {
            Target::System(self.path.clone())
        } else {
            Target::Viewer {
                path: self.path.clone(),
                line: self.line,
            }
        }
    }
}

/// S16 (PR #1310): whether the system's default app may open `path`, as
/// the session's path links check it (`probe_path`): not an executable
/// file, and a name and a target (a link opens what it points to) the
/// system's apps only show ([`safe_to_open`]). Asked on a click, never in
/// a frame.
pub(super) fn system_opens(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| opens(&meta, path))
}

/// S16 (PR #1310): whether the system's default app may open `path`, of
/// which `meta` was read: not an executable file, and a name and a target
/// (a link opens what it points to) the system's apps only show
/// ([`safe_to_open`]).
fn opens(meta: &std::fs::Metadata, path: &Path) -> bool {
    let dir = meta.is_dir();
    (dir || meta.is_file())
        && !executable(meta)
        && safe_to_open(path, dir)
        && std::fs::canonicalize(path).is_ok_and(|target| safe_to_open(&target, dir))
}

/// S7 (PR #1310, round 3): whether a path is on another machine: a UNC
/// root (`\\host\share\x`, `//host/share/x`), as written, or on Windows
/// the NT prefix (`\??\UNC\host\share\x`), which reaches shares with a
/// single leading separator. A scan asks the
/// disk of no such path: reaching a network host, which may ask for an
/// authentication, takes a click.
///
/// Scope (round 4): the guard is lexical, on the path as printed. A path
/// that looks local and reaches a network share through a symlink, a
/// mount or a mapped drive is not told apart here, and a working folder
/// under a UNC root turns none of its relative candidates into links,
/// since each is resolved under it and so written under the root too.
fn on_network(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    let root = bytes.first().is_some_and(|b| matches!(b, b'\\' | b'/'))
        && bytes.get(1).is_some_and(|b| matches!(b, b'\\' | b'/'));
    root || (cfg!(windows) && bytes.starts_with(br"\??\"))
}

/// S7 (PR #1310, round 2): whether `path` is a regular file or a folder
/// now, as a link was read to be. Asked on a click or by its menu, for a
/// hit that outlived a change of the file it names.
pub(super) fn regular_or_dir(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_dir() || meta.is_file())
}
/// A file with an execute permission bit: opening it may run it.
fn executable(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// The links of the last frame: looked for again when the rows or the
/// folders change, or when a batch of the disk's answers is stored (S11).
#[derive(Default)]
pub(super) struct Links {
    key: Option<u64>,
    /// The folders a relative link is read in, in order: the foreground
    /// program's, the shell's, the pane's starting one (`[]`: none).
    pub(super) folders: Vec<PathBuf>,
    /// The folders the disk was last asked under.
    asked_in: Vec<PathBuf>,
    /// When the earliest standing miss stops standing (S2): the frame then
    /// reads the rows again, though they and the folders stayed the same.
    rescan_at: Option<Instant>,
    /// The repository root of the first folder inside one (S6), found
    /// again only when the folders change.
    root: Option<PathBuf>,
    /// Whether the folders changed and the root is still to be found, off
    /// the UI thread (S20 of PR #1310).
    root_pending: bool,
    /// Which visit to the folder list this is (S2 of PR #1310, round 2): a
    /// root looked up under an earlier visit to the same folders is dropped.
    visit: u64,
    seen: Seen,
    spans: Vec<LinkSpan>,
    /// PR #1310, round 6: how many of `spans`, at its end, are the OSC 8
    /// links the last frame added after the scan's: the next frame replaces
    /// them, so a pane left open adds none again.
    hyperlinks: usize,
}

impl Links {
    /// Links read in the folder `cwd` alone (none without one): a frame's
    /// starting point, for a test, which has no executor to ask the disk
    /// on: its frames ask on the calling thread.
    #[cfg(test)]
    pub(super) fn in_folder(cwd: Option<PathBuf>) -> Self {
        Self {
            folders: cwd.into_iter().collect(),
            seen: Seen::blocking(),
            ..Default::default()
        }
    }

    /// The links of `rows`: looked for again when the rows, the folders or
    /// what they are `shown` with change, or since a batch of the disk's
    /// answers was stored.
    pub(super) fn get(
        &mut self,
        rows: &[Row<Square>],
        shown: &Shown,
        uri_of: impl Fn(u16) -> Option<String>,
    ) -> &[LinkSpan] {
        let key = link_key(rows, shown);
        let lines = link_lines(rows, shown);
        if self.outdated(key, Instant::now()) {
            self.scan(&lines, Instant::now());
            self.key = Some(key);
        }
        // PR #1310, round 5: the program's OSC 8 links ask the disk nothing.
        // Round 6: they replace the last frame's, and are not added to them.
        let scanned = self.spans.len() - self.hyperlinks;
        self.spans.truncate(scanned);
        self.spans.extend(hyperlink_spans(&lines, &|id| uri_of(id)));
        self.hyperlinks = self.spans.len() - scanned;
        &self.spans
    }

    /// Whether the links of the frame of `key` are outdated at `now`: the
    /// rows or the folders changed, or a standing miss stopped standing
    /// since (S2); before that the last frame's links stand.
    fn outdated(&self, key: u64, now: Instant) -> bool {
        self.key != Some(key)
            || self.asked_in != self.folders
            || self.rescan_at.is_some_and(|at| now >= at)
    }

    /// The links of `lines`, read at `now` (S11): those the disk's standing
    /// answers make; the other candidates are the scan's batch, for the
    /// pane to ask off the UI thread.
    fn scan(&mut self, lines: &[LogicalLine], now: Instant) -> &[LinkSpan] {
        // Other folders name other paths: no answer stands, and no batch
        // asked under them comes back. The repository root belongs to the
        // folders.
        if self.asked_in != self.folders {
            self.visit += 1;
            // S20 (PR #1310): a pane asks for the root off the UI thread,
            // with its next batch ([`Self::pending_root`]), never while a
            // frame holds the terminal; a frame that asks the disk on the
            // calling thread (a test's) finds it now.
            self.root = self
                .seen
                .blocking
                .then(|| repository_root_of(&self.folders))
                .flatten();
            self.root_pending = !self.seen.blocking;
            self.seen.clear();
        }
        self.asked_in = self.folders.clone();
        self.hyperlinks = 0;
        self.spans = spans(
            lines,
            &self.folders,
            self.root.as_ref(),
            dirs::home_dir().as_deref(),
            self.seen.at(now),
        );
        self.rescan_at = self.seen.next_expiry();
        &self.spans
    }

    /// The candidates the last scan found no standing answer for (S11):
    /// one batch, each once, to ask off the UI thread with [`ask`] under
    /// the pane's folders; it carries the visit to them.
    pub(super) fn batch(&mut self) -> Batch {
        Batch {
            keys: self.seen.batch(),
            visit: self.visit,
        }
    }

    /// S20 (PR #1310): the folders whose repository root the pane is to
    /// find off the UI thread ([`repository_root_of`]), once per folder
    /// set until it is told ([`Self::found_root`]), with the visit to the
    /// folder list they were asked under (S2 of PR #1310, round 2);
    /// `None` while none is pending.
    pub(super) fn pending_root(&mut self) -> Option<(Vec<PathBuf>, u64)> {
        if !self.root_pending {
            return None;
        }
        self.root_pending = false;
        Some((self.folders.clone(), self.visit))
    }

    /// S20: the root found for the pane's folders on visit `visit`. Kept
    /// and read in from the next frame on (a diff header's links depend on
    /// it); one of an earlier visit to the same folders (S2 of PR #1310,
    /// round 2) is not theirs, and is dropped.
    pub(super) fn found_root(&mut self, root: Option<PathBuf>, visit: u64) {
        if visit != self.visit {
            return;
        }
        self.root = root;
        self.root_pending = false;
        self.key = None;
    }

    /// The answers of a batch asked under `folders` at `now` (S11): kept,
    /// and the next frame is read again. A batch asked under other folders
    /// than the pane's now names other paths: dropped.
    pub(super) fn store(&mut self, answered: Answered, folders: &[PathBuf], now: Instant) {
        let Answered { answers, visit } = answered;
        // S3 (PR #1310): a batch of an earlier visit to the same folders
        // names the same keys as the current one's; its answer is dropped
        // before it touches the answers or the in-flight entries, so it
        // takes no key the current batch still waits for.
        if self.folders != folders || visit != self.visit {
            return;
        }
        self.seen.store(answers, now);
        self.key = None;
    }

    /// The repository root as last found, for a test.
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The link the pointer clicked, as the last frame found it.
    pub(super) fn span(&self, index: usize) -> Option<LinkSpan> {
        self.spans.get(index).cloned()
    }
}

/// The readings of a logical line, as ranges of its characters (S5): the
/// links as written, the guesses and the repo-root guesses. The disk alone
/// makes a reading a link, whichever bucket holds it.
#[derive(Debug, Default)]
pub(super) struct Readings {
    /// The paths a regex finds from their root (Orca's port of VS Code's
    /// detector), and the bare names with a dot (S11).
    pub(super) paths: Vec<(usize, usize)>,
    /// Readings the text alone leaves doubtful (paths with spaces, P5).
    pub(super) guesses: Vec<(usize, usize)>,
    /// A git diff's `a/` and `i/` paths, read against the repository's
    /// root (P3).
    pub(super) repo_root: Vec<(usize, usize)>,
    /// PR #1310, round 5 (S2, S5): the web addresses, `http://` and
    /// `https://`, of a Markdown destination or bare in the text.
    pub(super) web: Vec<(usize, usize)>,
}

impl Readings {
    /// The line's first reading as written, whichever bucket holds it. A
    /// guess is none of a row's offer: the joins read the separator bucket.
    fn first(&self) -> Option<(usize, usize)> {
        [&self.paths, &self.repo_root]
            .into_iter()
            .flatten()
            .copied()
            .min_by_key(|&(from, _)| from)
    }
}

/// The readings of a logical line (S11, S5). A match inside a URL scheme
/// is no path. A bare name needs a dot or a known name without one (S3),
/// and one inside a path's range is none.
pub(super) fn cut(text: &[char]) -> Readings {
    let mut readings = Readings::default();
    // S10 (Orca's `terminal-markdown-file-links.ts`): a Markdown link is
    // read first, and its label and brackets are blanked for every other
    // reading, so a path-like label names nothing.
    let (mut marked, mut blanked) = markdown(text);
    // PR #1310, round 5 (S2, S5): a bare web address is read before the
    // paths, and its characters are blanked for them: what only trails it
    // in prose is left off, as a `file:` URI's. Only `http` and `https`.
    let web = web_addresses(text);
    for &(from, to) in &web {
        blanked[from..to].fill(' ');
    }
    let text: &[char] = blanked.as_slice();
    let string: String = text.iter().collect();
    // S10 (Orca's `terminal-file-uri-link.ts`): a `file:` URI is a reading
    // on its own cells, kept when it names a file of this machine.
    for found in FILE_URI.find_iter(&string) {
        let from = string[..found.start()].chars().count();
        let token = trimmed_uri(found.as_str());
        if file_uri(token).is_some() {
            marked.push((from, from + token.chars().count()));
        }
    }
    if string.contains(['/', '\\']) {
        let mut previous_end = 0;
        for found in PATH.find_iter(&string) {
            let mut from = string[..found.start()].chars().count();
            let path = found.as_str();
            let mut to = from + path.chars().count();
            // S10: a `#L12` fragment ends where a letter, a digit, `_`, a
            // separator or a `-` follows it (Orca's fragment lookahead).
            if let Some((at, _)) = hash_fragment(path)
                && text
                    .get(to)
                    .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '/' | '\\' | '-'))
            {
                to = from + path[..at].chars().count();
            }
            let end = to;
            // 'psql:/a.sql': a word's last letter is no drive, and a match
            // inside a URL scheme is no path.
            let drive =
                path.starts_with(|c: char| c.is_ascii_alphabetic()) && path[1..].starts_with(':');
            let word =
                from > 0 && (text[from - 1] == '_' || text[from - 1].is_ascii_alphanumeric());
            // PR #1310, round 3: the scheme is glued to the match: from the
            // last whitespace on, and none after a space. A word and a colon
            // before (`label: src/a.rs`, `error: b.rs`, `absoluta: C:\x`, after
            // another word or not) is a label, not a scheme.
            let before = string[..found.start()]
                .rsplit_once(|c: char| c.is_whitespace())
                .map_or(&string[..found.start()], |(_, rest)| rest);
            if SCHEME.is_match(before) {
                previous_end = end;
                continue;
            }
            while from < to && LEADS.contains(&text[from]) {
                from += 1;
            }
            while to > from && TRAILS.contains(&text[to - 1]) {
                to -= 1;
            }
            // S7: a word-glued drive is read no lower than the end of the
            // previous match (Orca's `previousMatchEnd`).
            let floor = previous_end.max(1);
            previous_end = end;
            if from >= to {
                continue;
            }
            if drive && word {
                // S7 (Orca's `readWordGluedDriveRange`): `-IC:\x`, `fooC:\y`,
                // but not inside a URL scheme (S11, Orca's `isInsideUriScheme`).
                let scheme = string.contains("://");
                if !scheme && let Some(start) = from.checked_sub(2).filter(|&s| s >= floor) {
                    guess(&mut readings, (start, to));
                }
                continue;
            }
            readings.paths.push((from, to));
            grow(text, from, to, &mut readings);
            // S7 (Orca's `trimGluedNonAsciiProse`): prose above U+007F glued
            // to the end is cut, when a letter or a digit precedes the cut.
            let mut cut = to;
            while cut > from && text[cut - 1] as u32 > 0x7F {
                cut -= 1;
            }
            if cut < to && cut > from && text[cut - 1].is_ascii_alphanumeric() {
                guess(&mut readings, (from, cut));
            }
            // S7 (Orca's `trimLeadingGluedCjkProse`): a run of CJK prose at
            // the start is cut, when a letter, a digit, a dot or an
            // underscore follows. The body keeps its own CJK characters.
            let mut start = from;
            while start < to && is_cjk(text[start]) {
                start += 1;
            }
            if start > from && start < to && starts_a_path(text[start]) {
                guess(&mut readings, (start, to));
            }
            // S7 (Orca's `readScopedPackageRange`): `@scope/pkg` is read
            // from the `@`, after whitespace, an opener, a quote or the
            // row's start, and not when a dot follows.
            let scoped = from
                .checked_sub(1)
                .is_some_and(|at| text[at] == '@' && text[from] != '.');
            if scoped
                && from
                    .checked_sub(2)
                    .is_none_or(|at| text[at].is_whitespace() || LEADS.contains(&text[at]))
            {
                guess(&mut readings, (from - 1, to));
            }
        }
    }
    // S6: the paths of a git diff's header, read against the repository's
    // root (Orca's `readGitDiffUnprefixedRange`): a line that starts with
    // `--- `, `+++ `, `diff --git ` (two paths) or a rename or copy header.
    // Such a reading yields to no reading of the separator regex.
    for (header, two, prefixed) in GIT_HEADERS {
        if !string.starts_with(header) {
            continue;
        }
        let mut from = header.chars().count();
        while let Some(reading) = git_path(text, from, &readings.paths, prefixed) {
            readings.repo_root.push(reading);
            if !two || text.get(reading.1) != Some(&' ') {
                break;
            }
            from = reading.1 + 1;
        }
    }
    for found in QUOTED.captures_iter(&string) {
        // S8 (Orca's `detectQuotedSpacedPathRanges`): the quotes mark
        // where a spaced path starts, which growth alone cannot see. The
        // prefix and the quote follow no letter, digit, underscore or
        // separator; the quoted text holds no URL, and a separator or a
        // file name. The guess is the quoted text: the quotes are not the
        // path's cells.
        let whole = found.get(0).unwrap();
        let glued = string[..whole.start()]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '/' | '\\'));
        let Some(inner) = found.get(2).or_else(|| found.get(3)) else {
            continue;
        };
        let quoted = inner.as_str();
        let last = quoted.split_whitespace().next_back().unwrap_or_default();
        let named = quoted.contains(['/', '\\']) || FILENAME.is_match(last);
        if glued || quoted.contains("://") || !named {
            continue;
        }
        let from = string[..inner.start()].chars().count();
        guess(&mut readings, (from, from + quoted.chars().count()));
    }
    readings
        .paths
        .retain(|&(a, b)| !readings.repo_root.iter().any(|&(c, d)| a < d && c < b));
    for found in TOKEN.find_iter(&string) {
        let from = string[..found.start()].chars().count();
        let mut to = from + found.as_str().chars().count();
        while to > from && TRAILS.contains(&text[to - 1]) {
            to -= 1;
        }
        if to <= from {
            continue;
        }
        let word: String = text[from..to].iter().collect();
        let name = word.split_once(':').map_or(word.as_str(), |(name, _)| name);
        // S3: a bare name has a dot or is a known one; it is 2 to 100
        // characters long.
        let bare = (2..=100).contains(&name.chars().count())
            && (name.contains('.') || KNOWN.contains(&name))
            && BARE.is_match(&word);
        let inside = readings
            .paths
            .iter()
            .chain(&readings.repo_root)
            .chain(&marked)
            .chain(&web)
            .any(|&(a, b)| a < to && from < b);
        if bare && !inside {
            readings.paths.push((from, to));
        }
    }
    // S10: the destinations and the URIs are read first; a reading of the
    // other detectors that overlaps one is the same words read again.
    let overlaps = |range: &(usize, usize)| marked.iter().any(|&(a, b)| range.0 < b && a < range.1);
    readings.paths.retain(|range| !overlaps(range));
    readings.guesses.retain(|range| !overlaps(range));
    readings.repo_root.retain(|range| !overlaps(range));
    for range in marked {
        let at = readings.paths.partition_point(|other| other.0 < range.0);
        readings.paths.insert(at, range);
    }
    readings.web = web;
    readings
}

/// PR #1310, round 5 (S2, S5): the bare web addresses in `text`, without
/// what only trails them in prose. One the length cap cuts between a
/// character and its marks would open another address than it shows: none.
fn web_addresses(text: &[char]) -> Vec<(usize, usize)> {
    let whole: String = text.iter().collect();
    WEB_ADDRESS
        .find_iter(&whole)
        .filter(|found| !whole[found.end()..].starts_with(is_mark))
        .map(|found| {
            let from = whole[..found.start()].chars().count();
            (from, from + trimmed_uri(found.as_str()).chars().count())
        })
        .collect()
}

/// The text of `line` that may name a web address by itself: the label of an
/// OSC 8 hyperlink reads as blanks, as the hyperlink says where it opens. The
/// paths read the label too (`ls --hyperlink` links a file to its `file:`
/// URI, which is no web link).
fn web_text(line: &LogicalLine) -> Vec<char> {
    let cells = line.text.iter().zip(&line.hyperlinks);
    cells
        .map(|(&c, hyperlink)| if hyperlink.is_some() { ' ' } else { c })
        .collect()
}

/// S6: the path a git header names at `from`, as Orca reads it: to the end
/// of the separator regex's reading there, else to the next space without
/// what only trails. A git prefix is left off; a path without one is read
/// as is. A rename or copy header names repository-relative paths with no
/// artificial prefix (`rename from a/name.rs` is the path `a/name.rs`), so
/// its prefix is kept.
fn git_path(
    text: &[char],
    from: usize,
    paths: &[(usize, usize)],
    prefixed: bool,
) -> Option<(usize, usize)> {
    if text.get(from).is_none_or(|c| c.is_whitespace()) {
        return None;
    }
    let to = paths
        .iter()
        .find(|&&(start, _)| start == from)
        .map_or_else(
            || {
                let end = from
                    + text[from..]
                        .iter()
                        .position(|c| c.is_whitespace())
                        .unwrap_or(text.len() - from);
                let mut to = end;
                while to > from && TRAILS.contains(&text[to - 1]) {
                    to -= 1;
                }
                Some(to)
            },
            |&(_, end)| Some(end),
        )?;
    let prefix =
        prefixed && matches!(text.get(from..from + 2), Some(&[c, '/']) if GIT_PREFIX.contains(&c));
    let from = from + if prefix { 2 } else { 0 };
    (from < to).then_some((from, to))
}
/// A path from its root: '~', a separator, '.' or '..', a drive letter or a
/// word, then a separator; path characters; a line and a column. S10: on
/// any host, as on Orca's Windows one, a UNC root comes first (its host or
/// share may end in `$` when a separator, a non-path character or the end
/// of the text follows), and `/E:/` is one drive root.
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?:[\\/]{{2}}{UNC_SEGMENT}\$?[\\/]{UNC_SEGMENT}(?:\$(?:[^{PATH_BODY}]|$))?|\/[A-Za-z]:\/|~[\\/]|[\\/]|\.{{1,2}}[\\/]|[A-Za-z]:[\\/]|[\p{{L}}\p{{N}}\p{{M}}._-]+[\\/])[{PATH_BODY}]*(?::\d+)?(?::\d+)?(?:#{LINE_HASH})?",
    ))
    .unwrap()
});
/// A bare name, with its line and column.
static BARE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\.?[A-Za-z0-9_][A-Za-z0-9._+-]*(:\d+)?(:\d+)?$").unwrap());
/// A bare name's token: what stands between the punctuation around a path
/// (Orca's `WORD_TOKEN_REGEX`, and the middle dot the pane separates on).
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[^\s()\[\]{}'",;<>|`\x{b7}]+"#).unwrap());
/// The scheme a match sits in.
static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());
/// The headers of a git diff whose path is read against the repository's
/// root, whether the line names two paths (S6), and whether git puts its
/// `a/`, `b/`… prefixes before them (a rename or copy header does not).
const GIT_HEADERS: [(&str, bool, bool); 7] = [
    ("--- ", false, true),
    ("+++ ", false, true),
    ("diff --git ", true, true),
    ("rename from ", false, false),
    ("rename to ", false, false),
    ("copy from ", false, false),
    ("copy to ", false, false),
];
/// The prefixes git puts before a diff's paths (Orca's
/// `GIT_DIFF_PATH_PREFIX_PATTERN`).
const GIT_PREFIX: [char; 8] = ['a', 'b', 'c', 'i', 'o', 'w', '1', '2'];
const LEADS: [char; 5] = ['(', '[', '{', '"', '\''];
const TRAILS: [char; 9] = [')', ']', '}', '"', '\'', ',', ';', '.', ':'];

/// S7: whether `c` starts the path CJK prose glued to: a letter, a digit,
/// a dot or an underscore (Orca's `trimLeadingGluedCjkProse`).
fn starts_a_path(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_')
}

/// S7: a guess around a match is one reading: one equal to a reading as
/// written, or to a guess already made, would link the same cells twice.
fn guess(readings: &mut Readings, range: (usize, usize)) {
    let known = readings.paths.contains(&range) || readings.guesses.contains(&range);
    if !known {
        readings.guesses.push(range);
    }
}

/// S10: the characters of a path's body (Orca's `LOCAL_PATH_CHAR`).
const PATH_BODY: &str = r"\p{L}\p{N}\p{M}._~\-/%+@\\()\[\]\u{30FB}\u{FF65}\u{301C}\u{FF5E}";
/// S10: a UNC host or share (Orca's `UNC_ROOT_SEGMENT`).
const UNC_SEGMENT: &str = r"[\p{L}\p{N}\p{M}._-]+";
/// S3: the bare names without a dot that are readings: Orca's known names
/// (`extensionless-filenames.ts`), exactly, and this repository's top-level
/// folders (L10). The disk alone makes one a link.
const KNOWN: [&str; 19] = [
    "Makefile",
    "makefile",
    "GNUmakefile",
    "Dockerfile",
    "Containerfile",
    "justfile",
    "Justfile",
    "Rakefile",
    "Gemfile",
    "Procfile",
    "LICENSE",
    "README",
    "CHANGELOG",
    "AUTHORS",
    "NOTICE",
    "CONTRIBUTING",
    "docs",
    "crates",
    "scripts",
];
/// S10: a `file:` URI as a token (Orca's `FILE_URI_TOKEN`): one or two
/// slashes, then no whitespace, quote, bracket or bar.
static FILE_URI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bfile://?[^\s"`<>|]{1,2049}"#).unwrap());
/// PR #1310, round 5: a bare web address as a token, on the `file:` URI's
/// characters: `http://` or `https://`, not glued to a word before.
static WEB_ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bhttps?://[^\s"`<>|]{1,2049}"#).unwrap());
/// S10 (Orca's `LINE_HASH_FRAGMENT_SOURCE`): `L12`, `L12C5`, `L12-L30`,
/// `L12-30`.
const LINE_HASH: &str = r"[Ll](\d+)(?:[Cc](\d+))?(?:-[Ll]?\d+(?:[Cc]\d+)?)?";
/// The same, whole.
static HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^{LINE_HASH}$")).unwrap());
/// S10: what only trails a `file:` URI in prose (Orca's `TRAILING_PROSE_CHARS`).
const TRAILING_PROSE: [char; 10] = ['.', ',', ';', ':', '!', '?', '>', '"', '\'', '`'];

/// S10 (Orca's `detectTerminalMarkdownFileLinks`): the destinations of the
/// Markdown links `[label](destination)` of `text`, in order, and the text
/// with each label, its brackets and a title blanked: the destination
/// stays, the other readings scan the blanked text; without `](` the text
/// is returned as is. A destination with a scheme is no reading unless it
/// names a file.
fn markdown(text: &[char]) -> (Vec<(usize, usize)>, Vec<char>) {
    if !text.windows(2).any(|pair| pair == [']', '(']) {
        return (Vec::new(), text.to_vec());
    }
    let mut links = Vec::new();
    let mut blanked = Vec::with_capacity(text.len());
    let mut openings: Vec<usize> = Vec::new();
    let mut claimed = 0;
    let mut index = 0;
    while index < text.len() {
        let char = text[index];
        if char == '\\'
            && text
                .get(index + 1)
                .is_some_and(|c| c.is_ascii_punctuation())
        {
            index += 2;
            continue;
        }
        if char == '[' {
            openings.push(index);
        }
        index += 1;
        if text[index - 1] != ']' || text.get(index) != Some(&'(') {
            continue;
        }
        let link = openings.pop().filter(|&opening| {
            opening
                .checked_sub(1)
                .and_then(|at| text.get(at))
                .is_none_or(|c| !matches!(c, '/' | '\\'))
        });
        let Some((opening, (start, end, closing))) = link.and_then(|opening| {
            destination(text, index + 1, opening).map(|found| (opening, found))
        }) else {
            continue;
        };
        let href: String = text[start..end].iter().collect();
        if names_a_file(&href) {
            links.push((start, end));
        }
        blanked.extend_from_slice(&text[claimed..opening]);
        blanked.extend((opening..=closing).map(|at| {
            if (start..end).contains(&at) {
                text[at]
            } else {
                ' '
            }
        }));
        claimed = closing + 1;
        index = closing;
        openings.clear();
    }
    blanked.extend_from_slice(&text[claimed..]);
    (links, blanked)
}

/// S10 (Orca's `readDestination` and `findClosingIndex`): the destination
/// of the Markdown link whose label opens at `opening`, read from `at`
/// (after `](`): where it starts and ends in `text`, and its `)`. The
/// destination ends at a space, at the `)` that
/// closes the link, or, inside `<…>`, at the `>`; after it may come a
/// quoted title. A newline or a `<` ends the reading.
fn destination(text: &[char], at: usize, opening: usize) -> Option<(usize, usize, usize)> {
    let limit = (opening + 2049).min(text.len());
    let spaces_after = |mut at: usize| {
        while at < limit && text[at].is_whitespace() {
            at += 1;
        }
        at
    };
    let closing_after = |mut at: usize| -> Option<usize> {
        let quoted = spaces_after(at);
        if text.get(quoted) == Some(&')') {
            return Some(quoted);
        }
        let close = match text.get(quoted) {
            Some('"' | '\u{27}') if quoted > at => text[quoted],
            Some('(') if quoted > at => ')',
            _ => return None,
        };
        at = quoted + 1;
        while at < limit {
            if text[at] == close {
                let closing = spaces_after(at + 1);
                return (text.get(closing) == Some(&')')).then_some(closing);
            }
            if text[at] == '\\' && text.get(at + 1).is_some_and(|c| c.is_ascii_punctuation()) {
                at += 1;
            }
            at += 1;
        }
        None
    };
    let mut start = spaces_after(at);
    let angle = text.get(start) == Some(&'<');
    if angle {
        start += 1;
    }
    let mut depth = 0usize;
    let mut cursor = start;
    while cursor < limit {
        let char = text[cursor];
        if char == '\\'
            && text
                .get(cursor + 1)
                .is_some_and(|c| c.is_ascii_punctuation())
        {
            cursor += 2;
            continue;
        }
        if matches!(char, '\n' | '\r' | '<') {
            return None;
        }
        let ends = if angle {
            char == '>'
        } else {
            depth == 0 && (char == ')' || char.is_whitespace())
        };
        if ends {
            let closing = closing_after(if angle { cursor + 1 } else { cursor })?;
            return (cursor > start).then_some((start, cursor, closing));
        }
        if !angle {
            if char == '(' {
                depth += 1;
            }
            if char == ')' {
                depth = depth.saturating_sub(1);
            }
        }
        cursor += 1;
    }
    None
}

/// S10 (Orca's `routeNativeChatHref`): whether a Markdown destination names
/// a file: a `file:` URI; text without a scheme; a drive (`C:\x`); a file
/// location (`notes.md:12`, `Makefile:12`). A web address is no reading.
fn names_a_file(href: &str) -> bool {
    if href
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("file:"))
    {
        return true;
    }
    if !SCHEME.is_match(href) {
        return true;
    }
    let located = href.split_once(':').is_some_and(|(name, tail)| {
        line_of(tail).is_some()
            && !name.contains(['/', '\\'])
            && (name.contains('.') || KNOWN.contains(&name))
    });
    is_rooted(href) || located
}

/// S10 (Orca's `trimTrailingProse`): a `file:` URI's token ends before the
/// punctuation that only trails it in prose, and before a closer that
/// nothing in it opened.
fn trimmed_uri(token: &str) -> &str {
    let unclosed = |c: char| match c {
        ')' | ']' | '}' => 1,
        '(' | '[' | '{' => -1,
        _ => 0,
    };
    let mut closers: i32 = token.chars().map(unclosed).sum();
    let mut end = token.len();
    for (at, c) in token.char_indices().rev() {
        let closer = matches!(c, ')' | ']' | '}') && closers > 0;
        if !(TRAILING_PROSE.contains(&c) || closer) {
            break;
        }
        if closer {
            closers -= 1;
        }
        end = at;
    }
    &token[..end]
}

/// S10 (Orca's `fileUriToFilesystemPath` and `resolveTerminalFileUrlTarget`):
/// the path a `file:` URI names: its path percent-decoded (`%20` a space, a
/// bare `%` itself), `/C:/…` the drive path `C:/…`, and its `#L12` fragment
/// the line. A host other than the empty one or `localhost` names another
/// machine, which Orca's terminal pass rejects: `None`. A scheme alone
/// (`file:///`) names none either.
fn file_uri(uri: &str) -> Option<(PathBuf, Option<u32>)> {
    let body = uri
        .get(5..)
        .filter(|body| !body.chars().all(|c| c == '/'))?;
    let path = match body.strip_prefix("//") {
        Some(after) => {
            let host_end = after.find('/').unwrap_or(after.len());
            let (host, path) = after.split_at(host_end);
            (host.is_empty() || host.eq_ignore_ascii_case("localhost")).then_some(path)?
        }
        None => body,
    };
    let (path, fragment) = path.split_once('#').unwrap_or((path, ""));
    let mut decoded = percent_decoded(path.split('?').next().unwrap_or_default())?;
    let drive = |rest: &str| {
        let bytes = rest.as_bytes();
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
    };
    if let Some(rest) = decoded.strip_prefix('/')
        && drive(rest)
    {
        decoded = rest.to_string();
    }
    let line = HASH.captures(fragment).and_then(|m| line_of(&m[1]));
    Some((PathBuf::from(decoded), line))
}

/// S10 (Orca's `escapeLiteralPercent`, then `decodeURIComponent`): `%XX`
/// as a byte, and a `%` that starts no escape as itself. `None` when the
/// bytes are no UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
    let hex = |c: u8| (c as char).to_digit(16).map(|digit| digit as u8);
    let source = text.as_bytes();
    let mut bytes = Vec::with_capacity(source.len());
    let mut at = 0;
    while at < source.len() {
        if let (Some(high), Some(low)) = (
            (source[at] == b'%')
                .then_some(())
                .and_then(|_| source.get(at + 1))
                .and_then(|c| hex(*c)),
            source.get(at + 2).and_then(|c| hex(*c)),
        ) {
            bytes.push(high << 4 | low);
            at += 3;
        } else {
            bytes.push(source[at]);
            at += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

/// S10 (Orca's `splitPathLineHash`): a `#L12` fragment at the end of `path`
/// names its line: where the fragment starts in `path`, and the line. A
/// line of 0 is no line; no fragment leaves the path whole.
fn hash_fragment(path: &str) -> Option<(usize, u32)> {
    let (head, tail) = path.rsplit_once('#')?;
    if head.is_empty() {
        return None;
    }
    let found = HASH.captures(tail)?;
    Some((head.len(), line_of(&found[1])?))
}

/// S10: what the disk says of `path`, read as is: where it points, its
/// line, and whether it is a folder.
fn on_disk(path: PathBuf, line: Option<u32>) -> Option<Found> {
    // S7 (PR #1310, round 3): a path on another machine is not read.
    if on_network(&path) {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    // S17 (PR #1310): a folder or a regular file is a link; anything else
    // (a named pipe, a socket, a device) is none, as reading it can wait.
    if !meta.is_dir() && !meta.is_file() {
        return None;
    }
    Some((path.clone(), line, meta.is_dir(), opens(&meta, &path)))
}

/// S8: a word that ends in a file name (Orca's `FILENAME_PATTERN`).
static FILENAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.[\p{L}\p{N}][\p{L}\p{N}\p{M}_\+-]*(?::\d+)?(?::\d+)?[.,;:!?]*$").unwrap()
});
/// S8: a quoted text with spaces: up to two of `b`, `B`, `r`, `R`, `u`, `U`,
/// `f`, `F` before the quote (the prefix of a string), then the quoted
/// text, which holds a space.
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([bBrRuUfF]{1,2})?(?:"([^"\r\n]*(?: [^"\r\n]+)+)"|'([^'\r\n]*(?: [^'\r\n]+)+)')"#)
        .unwrap()
});
/// S8: the words a path with spaces takes at most, its own included
/// (Orca's `MAX_SPACED_PATH_WORDS`).
const MAX_SPACED_WORDS: usize = 10;

/// S8 (Orca's `growSpacedPathRanges`): a separator path grows forward over
/// the single-spaced words after its own word, each extension a guess, so
/// the disk says where the path ends (`docs/My Files/a.txt`). What only
/// trails a taken word is left off. Nothing grows
/// when more than a dot trails the reading inside its word, or when that
/// holds a URL or a separator. A relative path whose own word is already a
/// file name takes nothing, and one that is not stops at its first file
/// name word; a rooted path takes up to ten words. A rooted start or a URL
/// ends the growth. No word is taken backwards: `My Files/a.txt` alone is
/// no guess, as in Orca (the quotes mark such a start).
fn grow(text: &[char], from: usize, to: usize, readings: &mut Readings) {
    let word_to = |at: usize| {
        at + text[at..]
            .iter()
            .position(|c| c.is_whitespace())
            .unwrap_or(text.len() - at)
    };
    let raw_to = word_to(to);
    let rest: String = text[to..raw_to].iter().collect();
    if rest.chars().any(|c| c != '.') || rest.contains("://") || rest.contains(['/', '\\']) {
        return;
    }
    let own: String = text[from..raw_to].iter().collect();
    let rooted = is_rooted(&own);
    if !rooted && FILENAME.is_match(&own) {
        return;
    }
    let mut end = raw_to;
    for _ in 1..MAX_SPACED_WORDS {
        if text.get(end) != Some(&' ') || text.get(end + 1).is_none_or(|c| c.is_whitespace()) {
            break;
        }
        let next = word_to(end + 1);
        let word: String = text[end + 1..next].iter().collect();
        // What only trails a word (`a.txt),`) is no part of the path.
        let word = word.trim_end_matches(|c| TRAILS.contains(&c)).to_string();
        if word.is_empty() || word.contains("://") || is_rooted(&word) {
            break;
        }
        end = end + 1 + word.chars().count();
        guess(readings, (from, end));
        if !rooted && FILENAME.is_match(&word) {
            break;
        }
    }
}

/// S8: whether `word` starts a path from its root (`/x`, `~/x`, `./x`,
/// `../x`, `C:\x`): then it is no word of the path before it.
fn is_rooted(word: &str) -> bool {
    let bytes = word.as_bytes();
    word.starts_with(['/', '\\', '~'])
        || word.starts_with("./")
        || word.starts_with("../")
        || word.starts_with(".\\")
        || word.starts_with("..\\")
        || (bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

/// S7: a CJK character: the CJK punctuation, Hiragana, Katakana, Han and
/// the fullwidth forms, as Orca's `trimLeadingGluedCjkProse` cuts them.
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x30FF | 0x4E00..=0x9FFF | 0xAC00..=0xD7A3 | 0xFF00..=0xFFEF
    )
}

/// Whether the file is a web page.
fn is_web_page(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

/// S6: the repository root of `folder`: the topmost of its folders that
/// holds a `.git` entry, or none outside a repository. Found by the entry
/// alone: git never runs at link time. A folder under a UNC root has
/// none: its `.git` entries are network paths, a scan asks for none (S7,
/// PR #1310, round 4).
pub(super) fn repository_root(folder: &Path) -> Option<PathBuf> {
    if on_network(folder) {
        return None;
    }
    folder
        .ancestors()
        .filter(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
        .last()
}

/// S9 (PR #1310, round 2): the repository root of the first of `folders`
/// inside one, in their order, as the scan finds it on the calling thread.
pub(super) fn repository_root_of(folders: &[PathBuf]) -> Option<PathBuf> {
    folders.iter().find_map(|folder| repository_root(folder))
}

/// PR #1310, round 5 (S5): whether `url` may be a web link and open in the
/// browser: only an absolute `http` or `https` address, its scheme in
/// lowercase as the browser routing accepts it, with a well-formed
/// authority. A host outside ASCII is refused: it can pass for another; its
/// punycode form (`xn--`) is plain ASCII and opens. So is an authority with
/// `@` (userinfo), which can disguise the real host. Nothing else a
/// program's OSC 8 link names is a link: this decides, not the program.
pub(super) fn opens_in_browser(url: &str) -> bool {
    let scheme = url.starts_with("https://") || url.starts_with("http://");
    if !scheme
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '<' | '>'))
    {
        return false;
    }
    let authority = authority(url);
    if authority.contains('@') {
        return false;
    }
    let Ok(parsed) = authority.parse::<ureq::http::uri::Authority>() else {
        return false;
    };
    if parsed.host().is_empty() {
        return false;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        // An IPv6 address alone, or followed by a `:port`: anything else
        // after `]` (`https://[::1]foo/x`) is not a host the way it reads.
        return bracketed.split_once(']').is_some_and(|(address, tail)| {
            address.parse::<std::net::Ipv6Addr>().is_ok()
                && (tail.is_empty() || tail.strip_prefix(':').is_some_and(valid_port))
        });
    }
    authority
        .split_once(':')
        .is_none_or(|(_, port)| valid_port(port))
}

/// A port reads as digits only: `+80` parses as a u16, but it is not a
/// port the way it reads.
fn valid_port(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

/// What `url` names between `://` and its path, query or fragment.
fn authority(url: &str) -> &str {
    url.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    })
}

/// PR #1310, round 5 (S2, S5): the links the program's OSC 8 hyperlinks
/// name in `lines`: one web link per run of cells under the same hyperlink
/// (its `extras` id), to the URI `uri_of` gives it, on the run's cells
/// across a soft wrap. A run is none when its URI is unknown or does not open
/// in the browser ([`opens_in_browser`]), when it shows nothing (blank or
/// concealed cells alone), or when the label it is in shows another host
/// ([`names_only_its_hosts`]). A label is every linked cell in a row,
/// whatever URIs the program split it over, as they show as one text; one
/// the view may cut is not known whole, so it is no link either.
pub(super) fn hyperlink_spans(
    lines: &[LogicalLine],
    uri_of: &dyn Fn(u16) -> Option<String>,
) -> Vec<LinkSpan> {
    let mut spans = Vec::new();
    for line in lines {
        let mut start = 0;
        for label in line.hyperlinks.chunk_by(|a, b| a.is_some() == b.is_some()) {
            let (from, to) = (start, start + label.len());
            start = to;
            let cut = (line.cut_above && from == 0) || (line.cut_below && to == line.text.len());
            if cut || label[0].is_none() {
                continue;
            }
            // Each run of cells under one hyperlink: its URI and its end.
            let mut runs: Vec<(Option<String>, usize)> = Vec::new();
            // What the label shows, without its marks, and the run of each
            // character.
            let mut shown: Vec<(char, usize)> = Vec::new();
            let mut end = from;
            for run in label.chunk_by(|a, b| a == b) {
                let cells = end..end + run.len();
                end = cells.end;
                let text = line.text[cells].iter().filter(|c| !is_mark(**c));
                shown.extend(text.map(|&c| (if is_blank(c) { ' ' } else { c }, runs.len())));
                runs.push((run[0].and_then(uri_of), end));
            }
            let hosts: Vec<Option<String>> = runs
                .iter()
                .map(|(uri, _)| uri.as_deref().and_then(destination_host))
                .collect();
            if !names_only_its_hosts(&shown, &hosts) {
                continue;
            }
            let mut begin = from;
            for (at, (uri, end)) in runs.iter().enumerate() {
                let cells = &line.cells[begin..*end];
                begin = *end;
                if shown.iter().any(|&(c, run)| run == at && c != ' ') {
                    spans.extend(uri.as_deref().and_then(|uri| web_link(uri, cells)));
                }
            }
        }
    }
    spans
}

/// Whether `c` draws nothing of its own: a combining mark, a joiner, a
/// variation selector or another character that is only format.
fn is_mark(c: char) -> bool {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{M}\p{Cf}\p{Default_Ignorable_Code_Point}]").unwrap());
    !c.is_ascii() && MARK.is_match(c.encode_utf8(&mut [0; 4]))
}

/// Whether `c` shows as an empty cell: whitespace, the Braille blank or the
/// null notehead.
fn is_blank(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{2800}' | '\u{1D159}')
}

/// Whether every web address a label shows is on the host its cells open: a
/// label that shows one site and opens another is a trap. `label` is each
/// character shown (every blank as a space) with its run, an index in
/// `hosts`. Each `://` names a host, and all the runs of the text around it,
/// up to a blank, must open that host. A label with no `://` names none.
fn names_only_its_hosts(label: &[(char, usize)], hosts: &[Option<String>]) -> bool {
    label.split(|(c, _)| *c == ' ').all(|part| {
        let text: String = part.iter().map(|(c, _)| c.to_ascii_lowercase()).collect();
        text.match_indices("://").all(|(at, mark)| {
            named_host(&text[at + mark.len()..]).is_some_and(|named| {
                part.iter()
                    .all(|&(_, run)| hosts[run].as_deref() == Some(named))
            })
        })
    })
}

/// The host `rest`, the lowercase text after a `://` up to a blank, names:
/// without its port and one root dot, an IPv6 address in its brackets.
/// `None` when it is not plain: it is empty, it has a userinfo part (`@`),
/// or more than punctuation follows it with no `/`, `?` or `#` between
/// (`dest.test。example.org`), so that it can read as another host.
fn named_host(rest: &str) -> Option<&str> {
    let of_host = |c: char| c.is_ascii_alphanumeric() || "-.[]:@".contains(c);
    let end = rest.find(|c: char| !of_host(c)).unwrap_or(rest.len());
    let (authority, after) = rest.split_at(end);
    let goes_on = !after.starts_with(['/', '?', '#']) && after.contains(char::is_alphanumeric);
    if goes_on || authority.contains('@') {
        return None;
    }
    let host_end = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        authority.find(':').unwrap_or(authority.len())
    };
    let (host, port) = authority.split_at(host_end);
    let port_reads = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|port| port.bytes().all(|b| b.is_ascii_digit()));
    let host = host.strip_suffix('.').unwrap_or(host);
    (port_reads && !host.is_empty()).then_some(host)
}

/// The host `uri` opens, written as [`named_host`] writes one.
fn destination_host(uri: &str) -> Option<String> {
    let parsed = authority(uri).parse::<ureq::http::uri::Authority>().ok()?;
    let host = parsed.host().to_ascii_lowercase();
    Some(host.strip_suffix('.').unwrap_or(&host).to_string())
}

/// The links of `lines` under `folders`, and under the repository's `root`
/// for the readings of a diff's header: each reading the disk says names
/// something, with the cells it is drawn on. `seen` is the disk's answers
/// to the candidates asked before (S11): a candidate without one is no
/// link yet.
pub(super) fn spans(
    lines: &[LogicalLine],
    folders: &[PathBuf],
    root: Option<&PathBuf>,
    home: Option<&Path>,
    seen: &mut Seen,
) -> Vec<LinkSpan> {
    let mut spans = Vec::new();
    // PR #1310, round 5: without a folder the disk says nothing: only the
    // web addresses are links.
    let disk = !folders.is_empty();
    // Each line is read once: its links as written are its own links, and
    // its readings feed the row joins.
    let readings: Vec<Readings> = lines
        .iter()
        .map(|line| Readings {
            web: web_addresses(&web_text(line)),
            ..cut(&line.text)
        })
        .collect();
    for (line, readings) in lines.iter().zip(&readings) {
        let before = spans.len();
        // Each link pushed, with its reading and whether a guess made it.
        let mut made = Vec::new();
        let mut read_in = |folders: &[PathBuf], against: Option<&Path>, reading, guess| {
            let at = spans.len();
            if disk {
                link(&mut spans, line, reading, folders, against, home, seen);
            }
            if spans.len() > at {
                made.push((reading, guess));
            }
        };
        for reading in &readings.paths {
            read_in(folders, None, *reading, false);
        }
        // S7: a reading around a match is a link the same way: only when
        // the disk says so.
        for reading in &readings.guesses {
            read_in(folders, None, *reading, true);
        }
        // S6: a diff header's path is read against the root alone: no root,
        // no link.
        for reading in &readings.repo_root {
            if let Some(root) = root {
                read_in(std::slice::from_ref(root), Some(root), *reading, false);
            }
        }
        yield_to_whole(&mut spans, before, &made);
        // PR #1310, round 5 (S5): a web address is a link as written, on its
        // cells: the disk is not asked. One the view cuts would open short.
        for &(from, to) in &readings.web {
            if runs_out_of_view(line, from) {
                continue;
            }
            let url: String = line.text[from..to].iter().collect();
            spans.extend(web_link(&url, &line.cells[from..to]));
        }
    }
    // S5: a TUI wraps a line itself, so the row carries no wrap flag, and
    // other text (a label) may sit to the right of where it wrapped. A
    // word that ends at a space, followed directly by a row that starts
    // without one, is tried joined with what that row offers (and so on
    // over further rows, `heads`); only a join that exists on disk is a
    // link, so two lines that merely touch make none.
    let heads = heads(lines, &readings);
    let joined_from = spans.len();
    for (at, line) in lines.iter().enumerate() {
        let Some((next, head)) = disk
            .then(|| lines.get(at + 1).zip(heads.get(at + 1).cloned().flatten()))
            .flatten()
        else {
            continue;
        };
        if !follows(next, line) {
            continue;
        }
        for &(from, to) in &readings[at].paths {
            // A colon the reading left off is the start of a line suffix
            // that the lower row completes (`links.rs:` then `176-310`).
            let colon = line.text.get(to) == Some(&':');
            if !(colon || to == line.text.len() || line.text[to].is_whitespace()) {
                continue;
            }
            let word: String = line.text[from..to + usize::from(colon)].iter().collect();
            let mut pieces = Vec::new();
            // S5: a shorter continuation is tried before a longer one, so a
            // row after the path's end (`src/ma`, `in.rs`, `done.rs`) cannot
            // hide the two-row path by its own offer. S4 (PR #1310, round
            // 2): the candidate grows by the row's characters, never by a
            // cell count read as a byte offset. S3: at most `MAX_JOINED_ROWS`
            // rows are joined, bounding the candidates asked.
            let mut candidate = word.clone();
            let mut found = None;
            for &(index, from, to) in head.pieces.iter().take(MAX_JOINED_ROWS) {
                pieces.push((index, from, to));
                candidate.extend(&lines[index].text[from..to]);
                found = seen.answer(candidate.clone(), folders, home);
                if found.is_some() {
                    break;
                }
            }
            let Some((path, number, dir, system)) = found else {
                continue;
            };
            let mut cells = line.cells[from..to + usize::from(colon)].to_vec();
            for &(index, from, to) in &pieces {
                cells.extend_from_slice(&lines[index].cells[from..to]);
            }
            spans.push(LinkSpan {
                web: None,
                path,
                line: number,
                dir,
                system,
                parts: runs(&cells),
            });
        }
    }
    // A joined link replaces the link of its upper part alone (`links.rs`
    // with no line, under `links.rs:176-310`).
    let joined: Vec<(usize, usize)> = spans
        .iter()
        .skip(joined_from)
        .flat_map(|span| span.parts.iter())
        .flat_map(|&(row, col, count)| (col..col + count).map(move |col| (row, col)))
        .collect();
    let covered = |span: &LinkSpan| {
        span.parts
            .iter()
            .flat_map(|&(row, col, count)| (col..col + count).map(move |col| (row, col)))
            .all(|cell| joined.contains(&cell))
    };
    let mut at = 0;
    spans.retain(|span| {
        let keep = at >= joined_from || !covered(span);
        at += 1;
        keep
    });
    spans
}

/// Whether the web address at `from` in `line` may go on out of the visible
/// rows: nothing that ends an address ([`WEB_ADDRESS`]) stands between it
/// and an end of the line the view cuts.
fn runs_out_of_view(line: &LogicalLine, from: usize) -> bool {
    let text = web_text(line);
    let unbroken = |text: &[char]| {
        !text
            .iter()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '`' | '<' | '>' | '|'))
    };
    (line.cut_below && unbroken(&text[from..])) || (line.cut_above && unbroken(&text[..from]))
}

/// S8: a guess that is a link takes its whole range alone (`docs/My
/// Folder/a.txt`, quoted): the readings inside it, a folder `docs/My` that
/// exists too, are no links, as the first of them would open on a click.
/// `made` is what the line pushed after `from` in `spans`, each with its
/// reading and whether a guess made it.
fn yield_to_whole(spans: &mut Vec<LinkSpan>, from: usize, made: &[((usize, usize), bool)]) {
    let whole: Vec<(usize, usize)> = made
        .iter()
        .filter(|(_, guess)| *guess)
        .map(|(reading, _)| *reading)
        .collect();
    let within = |reading: (usize, usize)| {
        whole
            .iter()
            .any(|&(a, b)| a <= reading.0 && reading.1 <= b && reading != (a, b))
    };
    let kept: Vec<LinkSpan> = made
        .iter()
        .zip(spans.drain(from..))
        .filter(|((reading, _), _)| !within(*reading))
        .map(|(_, span)| span)
        .collect();
    spans.extend(kept);
}

/// PR #1310, round 5: a web link to `url` on `cells`; none when `url` does
/// not open in the browser ([`opens_in_browser`]).
fn web_link(url: &str, cells: &[(usize, usize, usize)]) -> Option<LinkSpan> {
    opens_in_browser(url).then(|| LinkSpan {
        path: PathBuf::new(),
        line: None,
        dir: false,
        system: false,
        web: Some(url.to_string()),
        parts: runs(cells),
    })
}

/// A candidate, the line's `reading` `(from, to)`, as a link when the disk
/// says it exists in one of `folders`. The disk's answers are kept by the
/// candidate's key; one read under `against` (the repository's root) has
/// its own, so the same words read under the pane's folders are another
/// candidate.
fn link(
    spans: &mut Vec<LinkSpan>,
    line: &LogicalLine,
    reading: (usize, usize),
    folders: &[PathBuf],
    against: Option<&Path>,
    home: Option<&Path>,
    seen: &mut Seen,
) {
    let (from, to) = reading;
    let candidate: String = line.text[from..to].iter().collect();
    let mut ask = |candidate: &str| seen.answer(key(candidate, against), folders, home);
    // S9: a line a tool prints after the path is read from the suffix, which
    // is no part of the path: the path without it is probed, and the suffix's
    // cells are the link's. A path the suffix leaves whole (a file so named)
    // is probed as written.
    let stripped = suffix(&line.text, from, to).map(|suffix| {
        (
            candidate[..candidate.len() - suffix.cut].to_string(),
            suffix,
        )
    });
    // S10: a `#L12` fragment at the reading's end names its line: the path
    // without it is probed, and the fragment's cells are the link's.
    let hashed = hash_fragment(&candidate).and_then(|(at, line)| {
        ask(&candidate[..at]).map(|found| (Some((found.0, Some(line), found.2, found.3)), to))
    });
    let (found, to) = match hashed.or_else(|| {
        stripped.as_ref().and_then(|(path, suffix)| {
            ask(path).map(|found| {
                (
                    Some((found.0, Some(suffix.line), found.2, found.3)),
                    to - suffix.cut + suffix.len,
                )
            })
        })
    }) {
        Some(found) => found,
        None => (ask(&candidate), to),
    };
    let Some((path, number, dir, system)) = found else {
        return;
    };
    // S9: a line a tool prints before the path (httpd, gfortran, Octave).
    let number = number.or_else(|| line_before(&line.text[..from]));
    spans.push(LinkSpan {
        web: None,
        path,
        line: number,
        dir,
        system,
        parts: runs(&line.cells[from..to]),
    });
}

/// S9 (Orca's `withEnclosedLineSuffix`): `(12` or `[12` at a reading's end,
/// which the path took as path characters, and the column and the bracket
/// or parenthesis that follow: MSBuild `path(12, 5):`, TSLint `path[12, 5]:`,
/// `path(12)`.
static PAREN_OPENED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\d+$").unwrap());
static PAREN_CLOSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:, ?(\d+))?\)(:)?").unwrap());
static BRACKET_OPENED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\d+$").unwrap());
static BRACKET_CLOSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:, ?(\d+))?\](:)?").unwrap());
/// S9: the same after a reading that stopped before the parenthesis (a bare
/// name: `notes.md(3, 4)`).
static OPENED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\((\d+)(?:, ?(\d+))?\)(:)?").unwrap());
/// S9 (Orca's `withToolLineSuffix`): `path: line 3`, `path: line 3, col 5`,
/// `path on line 3` (Babel, JSHint, PHP); the digits end a word.
static TOOL_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:: ?| on | )line (\d+)(?:,? col(?:umn)? (\d+))?(?:([^\p{L}\p{M}\p{N}_])|$)")
        .unwrap()
});
/// S9: `Line: 3 Column: 5` after the path, with or without a colon: MATLAB's
/// `File: a.m Line: 3 Column: 5`, `path: Line: 3 Column: 5`.
static LINE_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:: ?| )Line: (\d+) Column: (\d+)(?:([^\p{L}\p{M}\p{N}_])|$)").unwrap()
});
/// S9 (Orca's `withRustDoctestLine`): rustdoc's `path - Item::name (line 12)`
/// and `path - (line 12)`.
static RUSTDOC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ - (?:\S+ )?\(line (\d+)\)").unwrap());
/// S9 (Orca's `withLineBeforePath`): the line a tool prints before the path,
/// just before it: httpd `Syntax error on line 12 of path`, gfortran `At
/// line 12 of file path`, Octave `near line 12 of file path` and `near line
/// 12, column 5 in file path`, BibTeX `-- line 12 of file path`.
static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:Syntax error on line (\d+) of |(?:At |near |-- ?)line (\d+) of file '?|near line (\d+), column \d+ in file '?)$",
    )
    .unwrap()
});

/// S9: a line a tool prints after a path (Orca's line-suffix readers): how
/// many characters of the reading's end belong to the suffix, how many
/// characters after the reading it holds (the link's cells), and the line.
/// The column is dropped: a link has a line alone. None when no reader
/// reads one.
struct Suffix {
    cut: usize,
    len: usize,
    line: u32,
}

/// A line number: positive digits.
fn line_of(digits: &str) -> Option<u32> {
    digits.parse::<u32>().ok().filter(|line| *line > 0)
}

/// S9: the suffix of the reading `(from, to)` of `text`, as `Suffix` says.
fn suffix(text: &[char], from: usize, to: usize) -> Option<Suffix> {
    let path: String = text[from..to].iter().collect();
    let rest: String = text[to..].iter().collect();
    for (opened, closed) in [
        (&*PAREN_OPENED, &*PAREN_CLOSED),
        (&*BRACKET_OPENED, &*BRACKET_CLOSED),
    ] {
        if let Some(opened) = opened.find(&path) {
            let closed = closed.captures(&rest)?;
            let digits = &path[opened.start() + 1..];
            return Some(Suffix {
                cut: opened.as_str().len(),
                len: opened.end() + closed[0].chars().count() - opened.start(),
                line: line_of(digits)?,
            });
        }
    }
    let whole = |m: &regex::Captures<'_>, line: usize| {
        Some(Suffix {
            cut: 0,
            len: m[0].chars().count(),
            line: line_of(&m[line])?,
        })
    };
    if let Some(m) = OPENED.captures(&rest) {
        return whole(&m, 1);
    }
    // The last group is the character the digits end at: no part of the link.
    let read = |pattern: &Regex| {
        let m = pattern.captures(&rest)?;
        // The last group is the character the digits end at: no part of the link.
        let end = m.get(3).map_or(m[0].len(), |after| after.start());
        Some(Suffix {
            len: rest[..end].chars().count(),
            ..whole(&m, 1)?
        })
    };
    read(&TOOL_LINE)
        .or_else(|| read(&LINE_COLUMN))
        .or_else(|| RUSTDOC.captures(&rest).and_then(|m| whole(&m, 1)))
}

/// S9: the line printed just before a path that has none of its own.
fn line_before(before: &[char]) -> Option<u32> {
    let before: String = before.iter().collect();
    let m = BEFORE.captures(&before)?;
    [1, 2, 3]
        .into_iter()
        .filter_map(|group| m.get(group))
        .find_map(|digits| line_of(digits.as_str()))
}

/// What a row that starts without a space offers to the row above it: its
/// first word, and when that word ends at a space and the next row starts
/// without one too, that row's offer as well (a path over several rows). A
/// row behind the gutter the row above carries too offers its first word
/// after the gutter: the gutter is no part of a path.
#[derive(Clone)]
struct Head {
    text: String,
    /// The cells of `text`: `(line, from, to)` in `LogicalLine` characters.
    pieces: Vec<(usize, usize, usize)>,
}

/// `heads()[at]`: what `lines[at]` offers, as `Head` says.
fn heads(lines: &[LogicalLine], readings: &[Readings]) -> Vec<Option<Head>> {
    let mut heads: Vec<Option<Head>> = vec![None; lines.len()];
    for at in (0..lines.len()).rev() {
        let line = &lines[at];
        let shared = at > 0 && gutter(line).is_some() && gutter(&lines[at - 1]) == gutter(line);
        let Some((from, to)) = offer(line, &readings[at], shared) else {
            continue;
        };
        let mut head = Head {
            text: line.text[from..to].iter().collect(),
            pieces: vec![(at, from, to)],
        };
        // What a row offers ends at a space or at the row's end, so a row
        // it continues offers its own part in turn.
        let continues = lines.get(at + 1).is_some_and(|next| follows(next, line));
        if let Some(next) = heads
            .get(at + 1)
            .and_then(Option::as_ref)
            .filter(|_| continues)
        {
            head.text.push_str(&next.text);
            head.pieces.extend_from_slice(&next.pieces);
        }
        heads[at] = Some(head);
    }
    heads
}

/// What opens a row's offer: the punctuation a diff, a quote or a list
/// puts before a path.
const OPENS: [char; 13] = [
    '"', '\'', '`', '[', ']', '{', '}', '(', ')', ',', '\u{b7}', '|', '>',
];
/// A fragment of a path, as Orca's `HARD_WRAPPED_PATH_FRAGMENT_PATTERN`.
static FRAGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._~@%+=:,/\\-]+$").unwrap());

/// What a row offers to the row above it (S5), as a range of its text: its
/// first token after the margin, behind a gutter it shares with that row.
/// Two readings of a wrap, as alternatives. A token that is entirely a
/// path fragment is offered whole: a row a TUI wrapped is all path after
/// the wrap point. Otherwise the row's first reading is offered, when
/// nothing but what opens a path stands before it. A token that is none
/// of these (`▎` behind a gutter the row above has not) offers nothing.
fn offer(line: &LogicalLine, readings: &Readings, shared: bool) -> Option<(usize, usize)> {
    let mut from = lead(line)?;
    if shared {
        from += 2;
    }
    while line
        .text
        .get(from)
        .is_some_and(|c| c.is_whitespace() || OPENS.contains(c))
    {
        from += 1;
    }
    let to = from
        + line.text[from..]
            .iter()
            .position(|c| c.is_whitespace())
            .unwrap_or(line.text.len() - from);
    // A gutter glued to its row's text (` ▎al/mod.rs`): one character that
    // is no path character, and no letter or digit either (`éè/a.rs`).
    if line
        .text
        .get(from)
        .is_some_and(|c| !c.is_alphanumeric() && !FRAGMENT.is_match(&c.to_string()))
    {
        from += 1;
    }
    if from >= to {
        return None;
    }
    if is_fragment(&line.text[from..to]) {
        return Some((from, to));
    }
    let (start, end) = readings.first()?;
    (start >= from && start < to && line.text[from..start].iter().all(|c| OPENS.contains(c)))
        .then_some((start, end))
}

/// Whether `text` is all path characters, with a letter or a digit in it.
fn is_fragment(text: &[char]) -> bool {
    text.iter().any(|c| c.is_alphanumeric()) && FRAGMENT.is_match(&text.iter().collect::<String>())
}

/// The gutter a row shows after the margin it starts with: one character
/// that is no letter or digit, then a space (a quote bar or `>`). A card's
/// rows start with a space before the gutter.
fn gutter(line: &LogicalLine) -> Option<char> {
    let at = lead(line)?;
    match line.text.get(at..at + 2) {
        Some(&[c, after])
            if !c.is_whitespace() && !c.is_alphanumeric() && after.is_whitespace() =>
        {
            Some(c)
        }
        _ => None,
    }
}

/// Where a row's first character that is no space stands.
fn lead(line: &LogicalLine) -> Option<usize> {
    line.text.iter().position(|c| !c.is_whitespace())
}
/// Whether `next` is the row directly below the last row `line` draws on.
fn follows(next: &LogicalLine, line: &LogicalLine) -> bool {
    matches!(
        (line.cells.last(), next.cells.first()),
        (Some(&(row, _, _)), Some(&(below, _, _))) if below == row + 1
    )
}

/// S6, S11: a candidate's key in the cache: one read under the repository's
/// `against` is kept apart from the same words read under the pane's folders.
fn key(candidate: &str, against: Option<&Path>) -> String {
    match against {
        Some(root) => format!("{candidate}\0{}", root.display()),
        None => candidate.to_string(),
    }
}

/// A key of the cache again: the candidate, and the folder it is read
/// under alone (the repository's root), if any.
fn unkey(key: &str) -> (&str, Option<PathBuf>) {
    key.split_once('\0')
        .map_or((key, None), |(candidate, root)| {
            (candidate, Some(PathBuf::from(root)))
        })
}

/// S11: what a candidate's cache key points to: the candidate, read in the
/// pane's folders, or in the repository's root alone when the key says so.
fn probe_key(key: &str, folders: &[PathBuf], home: Option<&Path>) -> Option<Found> {
    let (candidate, root) = unkey(key);
    let root = root.as_ref().map(std::slice::from_ref);
    probe(candidate, root.unwrap_or(folders), home)
}

/// S11 (Orca's `terminal-path-existence-batch.ts`): the disk's answers
/// about a `batch` of candidates, read under `folders` and `home`: the work
/// of one scan, to run off the UI thread. A plain function, with nothing of
/// the pane: the answers are owned data, handed back to it. The batch has
/// each candidate once already, as the scan makes it.
pub(super) fn ask(batch: Batch, folders: Vec<PathBuf>, home: Option<PathBuf>) -> Answered {
    let answers = batch
        .keys
        .into_iter()
        .map(|key| {
            let found = probe_key(&key, &folders, home.as_deref());
            (key, found)
        })
        .collect();
    Answered {
        visit: batch.visit,
        answers,
    }
}

/// A scan's candidates to ask the disk about, with the visit to the
/// folders they were named under (S3 of PR #1310).
#[derive(Default)]
pub(super) struct Batch {
    keys: Vec<String>,
    visit: u64,
}

impl Batch {
    pub(super) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// The answers of a [`Batch`], with the visit it was asked under: a batch
/// of an earlier visit to the same folders is told from the current one's.
pub(super) struct Answered {
    visit: u64,
    answers: Vec<(String, Option<Found>)>,
}

/// Where `text` points: in the first of `folders` that has it. A path
/// with its own root (`~/x`, `/x`) is read once, in the first folder. A spaced
/// guess that is relative is also read joined to the folder (S8).
fn probe(text: &str, folders: &[PathBuf], home: Option<&Path>) -> Option<Found> {
    // S10: a `file:` URI names its path itself: no folder is joined to it.
    if text
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("file:"))
    {
        return file_uri(text).and_then(|(path, line)| on_disk(path, line));
    }
    // S3: a known bare name without a dot is read in a folder as is, with
    // the line a suffix names.
    let (name, line) = text
        .rsplit_once(':')
        .map_or((text, None), |(name, tail)| (name, line_of(tail)));
    let known = KNOWN.contains(&name);
    // S8: `paths::resolve` reads no relative text with a space. A spaced
    // guess that is relative is read joined to the folder, where it has a
    // root (a rooted one it reads as is).
    let joined = text.contains(' ') && !is_rooted(text);
    folders.iter().find_map(|cwd| {
        paths::resolve(text, cwd, home)
            .or_else(|| {
                joined
                    .then(|| {
                        let joined = cwd.join(text);
                        paths::resolve(&joined.to_string_lossy(), cwd, home)
                    })
                    .flatten()
            })
            .and_then(|span| on_disk(span.path, span.line))
            .or_else(|| known.then(|| on_disk(cwd.join(name), line)).flatten())
    })
}

/// What the grid shows of a link, read when a frame paints it and again when
/// a click is to open it: the link's own cells, one character on each side of
/// them (a whole wide one), and whether each of its rows soft-wraps. The rest
/// of its rows is left out, so a neighbor in a split or a clock may change.
#[derive(Clone, PartialEq)]
pub(super) struct PaintedLink {
    /// The line of the view's first row, counted from the first ever
    /// printed: scrolling keeps the lines counted so in place.
    top: i64,
    /// The screen it was read on: whether it is the alternate one, its
    /// columns and its rows. Another one's lines are other text.
    screen: (bool, usize, usize),
    /// The link's runs, `(line, first column, cells)`.
    parts: Vec<(i64, usize, usize)>,
    rows: Vec<PaintedRow>,
}

#[derive(Clone, PartialEq)]
struct PaintedRow {
    line: i64,
    wraps: bool,
    cells: Vec<PaintedCell>,
}

#[derive(Clone)]
struct PaintedCell {
    column: usize,
    wide: bool,
    concealed: bool,
    /// The character and its combining marks; a space for a cell that
    /// paints none.
    text: char,
    marks: Vec<char>,
    hyperlink: Option<Hyperlink>,
}

/// A hyperlink is its destination: one printed without an `id` gets a new
/// id each time, so the same link printed again is still the same.
impl PartialEq for PaintedCell {
    fn eq(&self, other: &Self) -> bool {
        let key = |cell: &Self| (cell.column, cell.wide, cell.concealed, cell.text);
        key(self) == key(other)
            && self.marks == other.marks
            && self.hyperlink.as_ref().map(Hyperlink::uri)
                == other.hyperlink.as_ref().map(Hyperlink::uri)
    }
}

/// The line of the live screen's first row, counted from the first line ever
/// printed.
fn screen_top(term: &Crosswords<Listener>) -> i64 {
    term.lines_evicted() as i64 + term.history_size() as i64
}

/// The line of the view's first row.
fn view_top(term: &Crosswords<Listener>) -> i64 {
    screen_top(term) - term.display_offset() as i64
}

impl PaintedLink {
    /// The link a frame draws on `parts`, `(row, first column, cells)` of the
    /// view. The frame holds the terminal, so the grid is what it draws.
    pub(super) fn new(
        term: &Crosswords<Listener>,
        parts: &[(usize, usize, usize)],
    ) -> Option<Self> {
        let top = view_top(term);
        let parts = parts
            .iter()
            .map(|&(row, col, count)| (top + row as i64, col, count))
            .collect();
        Self::read(term, top, parts)
    }

    /// Whether a press may take the link from the frame: the view didn't
    /// scroll since, and the grid still shows what the frame drew.
    pub(super) fn is_current(&self, term: &Crosswords<Listener>) -> bool {
        view_top(term) == self.top && self.still_shown(term)
    }

    /// Whether the grid still holds the link as the frame drew it, wherever
    /// the view is now.
    pub(super) fn still_shown(&self, term: &Crosswords<Listener>) -> bool {
        Self::read(term, self.top, self.parts.clone()).as_ref() == Some(self)
    }

    /// `parts` as the grid shows them now; none when it no longer holds one
    /// of their lines.
    fn read(
        term: &Crosswords<Listener>,
        top: i64,
        parts: Vec<(i64, usize, usize)>,
    ) -> Option<Self> {
        let screen = (
            term.mode().contains(Mode::ALT_SCREEN),
            term.columns(),
            term.screen_lines(),
        );
        let view = top..top + term.screen_lines() as i64;
        let row_at = |line: i64| {
            let line = line - screen_top(term);
            let held = -(term.history_size() as i64)..term.screen_lines() as i64;
            held.contains(&line).then(|| &term.grid[Line(line as i32)])
        };
        let wraps = |row: &Row<Square>| row.inner.last().is_some_and(|square| square.wrapline());
        let mut rows = Vec::new();
        for &(line, from, count) in &parts {
            let row = row_at(line)?;
            let to = from + count;
            let cells = &row.inner;
            let before = (0..from.min(cells.len()))
                .rev()
                .find(|&at| starts(cells[at]));
            let after = (to..cells.len()).find(|&at| starts(cells[at]));
            // At the row's edge the character beside the link is on the row
            // it wraps from or into, when it does; the text of a row that
            // doesn't wrap is another line's.
            if before.is_none() && view.contains(&(line - 1)) {
                let above = row_at(line - 1)?;
                let last = above.inner.iter().rposition(|square| starts(*square));
                let wraps = wraps(above);
                rows.push(PaintedRow {
                    line: line - 1,
                    wraps,
                    cells: last
                        .filter(|_| wraps)
                        .map(|at| painted_cell(term, above, at))
                        .into_iter()
                        .collect(),
                });
            }
            let shown = before.unwrap_or(from)..after.map_or(cells.len(), |at| at + 1);
            rows.push(PaintedRow {
                line,
                wraps: wraps(row),
                cells: shown
                    .filter(|&at| starts(cells[at]))
                    .map(|at| painted_cell(term, row, at))
                    .collect(),
            });
            if after.is_none() && wraps(row) && view.contains(&(line + 1)) {
                let below = row_at(line + 1)?;
                let first = below.inner.iter().position(|square| starts(*square));
                rows.push(PaintedRow {
                    line: line + 1,
                    // Where the row below ends is no edge of the link.
                    wraps: false,
                    cells: first
                        .map(|at| painted_cell(term, below, at))
                        .into_iter()
                        .collect(),
                });
            }
        }
        Some(Self {
            top,
            screen,
            parts,
            rows,
        })
    }
}

/// Whether a character starts in the cell: it is no second cell of a wide
/// one, nor the blank a wide one leaves where it didn't fit.
fn starts(square: Square) -> bool {
    !matches!(square.wide(), Wide::Spacer | Wide::LeadingSpacer)
}

/// The cell at `column` of `row`, as the pane paints it: a concealed one
/// (SGR 8) and one with no character of its own read as blanks.
fn painted_cell(term: &Crosswords<Listener>, row: &Row<Square>, column: usize) -> PaintedCell {
    let square = row.inner[column];
    let c = square.c();
    let concealed = term
        .grid
        .style_of(&square)
        .flags
        .contains(StyleFlags::HIDDEN);
    let blank = concealed || square.is_bg_only() || c.is_control() || c == KITTY_PLACEHOLDER;
    let extras = square
        .extras_id_checked()
        .and_then(|id| term.grid.extras_table.get(id));
    PaintedCell {
        column,
        wide: matches!(square.wide(), Wide::Wide),
        concealed,
        text: if blank { ' ' } else { c },
        marks: extras
            .filter(|_| !blank)
            .map_or_else(Vec::new, |extras| extras.zerowidth.clone()),
        hyperlink: extras.and_then(|extras| extras.hyperlink.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rio_vt::crosswords::grid::Scroll;
    use rio_vt::crosswords::style::StyleFlags;
    use rio_vt::crosswords::{Crosswords, CrosswordsSize};
    use rio_vt::event::{TerminalDamage, WindowId};
    use rio_vt::performer::handler::Processor;

    use super::super::card::wraps_in;
    use super::super::{DEFAULT_CURSOR, Listener, SCROLLBACK_LINES};
    use super::*;

    /// A scratch folder, unique per call: the files a line names.
    fn folder(name: &str, files: &[&str]) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gs-terminal-links-{name}-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for file in files {
            let path = dir.join(file.trim_end_matches('/'));
            if file.ends_with('/') {
                std::fs::create_dir_all(&path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"x").unwrap();
            }
        }
        dir
    }

    /// A line of single-cell characters on row 0.
    fn line(text: &str) -> LogicalLine {
        LogicalLine {
            text: text.chars().collect(),
            cells: text.chars().enumerate().map(|(i, _)| (0, i, 1)).collect(),
            hyperlinks: vec![None; text.chars().count()],
            cut_above: false,
            cut_below: false,
        }
    }

    /// What a line links: where each link points.
    fn linked(text: &str, cwd: &PathBuf) -> Vec<PathBuf> {
        linked_at(text, cwd, None)
    }

    /// What a line links, read in `cwd` and, for a diff header, against
    /// the repository's `root`.
    fn linked_at(text: &str, cwd: &PathBuf, root: Option<&PathBuf>) -> Vec<PathBuf> {
        let mut seen = Seen::blocking();
        spans(
            &[line(text)],
            std::slice::from_ref(cwd),
            root,
            None,
            &mut seen,
        )
        .iter()
        .map(|span| span.path.clone())
        .collect()
    }

    /// What a line's readings say, as written.
    fn shown(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let readings = cut(&chars);
        readings
            .paths
            .iter()
            .map(|&(s, e)| chars[s..e].iter().collect())
            .collect()
    }

    /// S5: a line's readings come in three buckets: the links as written,
    /// the guesses and the repo-root guesses (both empty until P3 and P5
    /// fill them).
    #[test]
    fn readings_are_sorted_into_links_guesses_and_repo_root_guesses() {
        let chars: Vec<char> = "see src/a.rs and readme.txt".chars().collect();
        let readings = cut(&chars);
        let shown = |ranges: &[(usize, usize)]| {
            ranges
                .iter()
                .map(|&(from, to)| chars[from..to].iter().collect::<String>())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&readings.paths), ["src/a.rs", "readme.txt"]);
        assert!(readings.guesses.is_empty());
        assert!(readings.repo_root.is_empty());
    }

    /// S5: Orca's other reading of a hard wrap: a row that is entirely a
    /// path fragment (`HARD_WRAPPED_PATH_FRAGMENT_PATTERN`) continues the
    /// path of the row above, behind its gutter or with none. The joined
    /// path is a link only when it exists on disk.
    #[test]
    fn a_row_that_is_entirely_a_path_fragment_continues_the_path_above() {
        let home = folder(
            "fragment",
            &[
                "Dev/github/gentle-shell-gpui/tmp/trace-remove.mjs",
                "Dev/github/gentle-shell-gpui/tmp/trace-rex/y/z.rs",
            ],
        );
        let first = "~/Dev/github/gentle-shell-gpui/tmp/trace-re";
        let over = |first: &str, rest: &str| {
            let mut seen = Seen::blocking();
            spans(
                &[row(first, 0), row(rest, 1)],
                std::slice::from_ref(&PathBuf::from("/nowhere")),
                None,
                Some(&home),
                &mut seen,
            )
        };
        let upper = format!(" \u{258e} {first}");
        let tmp = home.join("Dev/github/gentle-shell-gpui/tmp");
        for (rest, path) in [
            (" \u{258e}move.mjs", tmp.join("trace-remove.mjs")),
            ("move.mjs", tmp.join("trace-remove.mjs")),
            ("x/y/z.rs", tmp.join("trace-rex/y/z.rs")),
        ] {
            let spans = over(&upper, rest);
            assert_eq!(spans.len(), 1, "{rest:?} continues the path");
            assert_eq!(spans[0].path, path);
            let from = rest.chars().position(|c| c.is_alphanumeric()).unwrap();
            assert_eq!(
                spans[0].parts,
                [
                    (0, 3, first.chars().count()),
                    (1, from, rest.chars().count() - from)
                ]
            );
        }
        assert!(
            over(&upper, "nowhere.mjs").is_empty(),
            "a joined path that is not on disk is no link"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
    /// S11: a path after a word (`> tmp/readme.txt`), with every root Orca
    /// knows, on both separators, with a line and a column.
    #[test]
    fn a_path_is_detected_from_its_root_on_both_separators() {
        assert_eq!(shown("> tmp/readme.txt"), ["tmp/readme.txt"]);
        for path in [
            "./src/a.rs",
            "../x/y.rs",
            "~/a/b.rs",
            "C:\\Users\\a\\b.rs",
            "\\\\host\\share\\a.txt",
            "a/b.rs:12:5",
        ] {
            assert_eq!(shown(&format!("at {path} now")), [path], "{path}");
        }
    }

    /// S11: a match inside a URL scheme is no path (`psql:/a.sql:12` is not
    /// a drive `l:` either), and what only wraps or trails is trimmed.
    #[test]
    fn a_match_inside_a_url_scheme_is_no_path_and_wrappers_are_trimmed() {
        assert_eq!(shown("psql:/a.sql:12"), Vec::<String>::new());
        assert_eq!(shown("https://x/y.rs"), Vec::<String>::new());
        assert_eq!(shown("see (src/a.rs),"), ["src/a.rs"]);
        // PR #1310, round 5: `https://` names a web link (the test below).
        assert_eq!(
            web_shown("https://x/y.rs"),
            ["https://x/y.rs"],
            "the URL is a web link"
        );
        assert!(
            found("https://x/y.rs", &folder("web-nofolder", &[]))
                .iter()
                .all(|span| span.web.is_some()),
            "and names no file"
        );
    }

    /// What a line's readings name as web addresses.
    fn web_shown(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        cut(&chars)
            .web
            .iter()
            .map(|&(s, e)| chars[s..e].iter().collect())
            .collect()
    }

    /// PR #1310, round 5 (S1, S2, S5): a bare web address is one web link
    /// on its cells, and no file path; what only trails it in prose is
    /// trimmed; a Markdown destination is one; other schemes are none; and
    /// the disk is asked nothing for one, with no folder too.
    #[test]
    fn a_bare_web_address_is_one_web_link_and_no_path() {
        let dir = folder("web", &["x/y.rs"]);
        let links = |text: &str| found(text, &dir);
        let one = |spans: &[LinkSpan]| {
            assert_eq!(spans.len(), 1, "{spans:?}");
            assert!(spans[0].web.is_some(), "{spans:?}");
            assert!(spans[0].path.as_os_str().is_empty(), "no path");
        };
        let row = "https does not work: for example with this:  https://github.com/Gentleman-Programming/gentle-shell-gpui/pull/1310#pullrequestreview-6416374866";
        let url = "https://github.com/Gentleman-Programming/gentle-shell-gpui/pull/1310#pullrequestreview-6416374866";
        let spans = links(row);
        one(&spans);
        assert_eq!(spans[0].target(), Target::Web(url.to_string()));
        assert_eq!(
            spans[0].parts,
            [(0, row.find(url).unwrap(), url.chars().count())]
        );
        for (text, kept) in [
            (format!("{url}."), url),
            (format!("{url})"), url),
            ("see (https://x/y.rs)., now".to_string(), "https://x/y.rs"),
            ("[a](https://x/y)".to_string(), "https://x/y"),
        ] {
            let spans = links(&text);
            one(&spans);
            assert_eq!(spans[0].target(), Target::Web(kept.to_string()), "{text}");
        }
        assert!(links("ftp://x/y").is_empty(), "another scheme is no link");
        assert!(links("xhttps://x/y").is_empty(), "a word glued before");
        // The disk is asked nothing: no answer, no batch, with a folder and without.
        let mut seen = Seen::default();
        let asked = super::spans(
            &[line(&format!("{url} x/y.rs"))],
            std::slice::from_ref(&dir),
            None,
            None,
            &mut seen,
        );
        assert_eq!(
            asked.len(),
            1,
            "the web link alone: the path waits for the disk"
        );
        assert_eq!(seen.batch(), ["x/y.rs"], "only the path is a candidate");
        assert!(!seen.answers.contains_key(url));
        let none = PathBuf::new();
        let spans = found(&format!("{url} x/y.rs"), &none);
        assert_eq!(spans.len(), 1, "with no folder, the web link alone");
        one(&spans);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// PR #1310, round 5 (S2, S5): a run of cells under one OSC 8 hyperlink
    /// is one web link to its URI, across a soft wrap; the span closes where
    /// the hyperlink ends.
    #[test]
    fn a_hyperlink_run_is_one_web_link() {
        let marked = |text: &str, wrapped_after: Option<usize>, hyperlinks: &[Option<u16>]| {
            let mut col = 0;
            let cells = text
                .chars()
                .enumerate()
                .map(|(at, _)| {
                    if Some(at) == wrapped_after {
                        col = 0;
                    }
                    let cell = (
                        usize::from(wrapped_after.is_some_and(|after| at >= after)),
                        col,
                        1,
                    );
                    col += 1;
                    cell
                })
                .collect();
            LogicalLine {
                text: text.chars().collect(),
                cells,
                hyperlinks: hyperlinks.to_vec(),
                cut_above: false,
                cut_below: false,
            }
        };
        let uri_of = |id: u16| (id == 1).then(|| "https://e.com/a".to_string());
        let text = "a text here";
        let marks: Vec<Option<u16>> = text
            .chars()
            .enumerate()
            .map(|(at, _)| (2..6).contains(&at).then_some(1))
            .collect();
        assert!(
            hyperlink_spans(&[marked(text, None, &marks)], &|_| None).is_empty(),
            "no URI, no link"
        );
        let spans = hyperlink_spans(&[marked(text, None, &marks)], &uri_of);
        assert_eq!(spans.len(), 1);
        assert_eq!(
            spans[0].target(),
            Target::Web("https://e.com/a".to_string())
        );
        assert_eq!(spans[0].parts, [(0, 2, 4)], "the marked cells alone");
        // Across a soft wrap: row 0 up to `tex`, row 1 for `t here`.
        let spans = hyperlink_spans(&[marked(text, Some(5), &marks)], &uri_of);
        assert_eq!(spans.len(), 1, "one link over both rows");
        assert_eq!(spans[0].parts, [(0, 2, 3), (1, 0, 1)]);
    }

    /// The links of `url` as bare text, and those of an OSC 8 hyperlink to
    /// it on the word `text`, as the addresses they open.
    fn web_targets(url: &str) -> (Vec<Target>, Vec<Target>) {
        let targets =
            |spans: Vec<LinkSpan>| -> Vec<Target> { spans.iter().map(LinkSpan::target).collect() };
        let word = "text";
        let marked = LogicalLine {
            text: word.chars().collect(),
            cells: (0..word.len()).map(|col| (0, col, 1)).collect(),
            hyperlinks: vec![Some(1); word.len()],
            cut_above: false,
            cut_below: false,
        };
        (
            targets(found(url, &PathBuf::new())),
            targets(hyperlink_spans(&[marked], &|_| Some(url.to_string()))),
        )
    }

    fn assert_web_link(url: &str) {
        let link = vec![Target::Web(url.to_string())];
        assert!(opens_in_browser(url), "{url}");
        assert_eq!(web_targets(url), (link.clone(), link), "{url}");
    }

    fn assert_no_web_link(url: &str) {
        assert!(!opens_in_browser(url), "{url}");
        assert_eq!(web_targets(url), (Vec::new(), Vec::new()), "{url}");
    }

    /// A terminal of `columns` by 4 rows after `input` reached it.
    fn terminal(input: &str, columns: usize) -> Crosswords<Listener> {
        sized_terminal(input, columns, 4)
    }

    fn sized_terminal(input: &str, columns: usize, rows: usize) -> Crosswords<Listener> {
        let (events, _) = async_channel::unbounded();
        let mut term = Crosswords::new(
            CrosswordsSize::new(columns, rows),
            DEFAULT_CURSOR,
            Listener {
                events,
                relay: false,
            },
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        );
        write(&mut term, input);
        term
    }

    fn write(term: &mut Crosswords<Listener>, input: &str) {
        Processor::default().advance(term, input.as_bytes());
    }

    /// A web link as a test reads it: the address it opens and its cells.
    type ShownLink = (String, Vec<(usize, usize, usize)>);

    /// The web links `links` finds in what `term` shows, as a frame asks for
    /// them: the address each opens and its cells.
    fn shown_links(links: &mut Links, term: &mut Crosswords<Listener>) -> Vec<ShownLink> {
        let (mut rows, mut styles, mut extras) = (Vec::new(), Vec::new(), Default::default());
        term.snapshot_visible(&TerminalDamage::Full, &mut rows, &mut styles, &mut extras);
        let concealed =
            |row: usize, col: usize| styles[row][col].flags.contains(StyleFlags::HIDDEN);
        let marks = |id: u16| {
            extras
                .get(&id)
                .map_or(&[] as &[char], |extra| extra.zerowidth.as_slice())
        };
        let shown = Shown {
            concealed: &concealed,
            marks: &marks,
            wraps_in: wraps_in(term),
        };
        let uri_of = |id: u16| {
            let link = extras.get(&id)?.hyperlink.as_ref()?;
            Some(link.uri().to_string())
        };
        links
            .get(&rows, &shown, uri_of)
            .iter()
            .filter_map(|span| Some((span.web.clone()?, span.parts.clone())))
            .collect()
    }

    /// The addresses the web links of `input` open, on 60 columns.
    fn opened(input: &str) -> Vec<String> {
        shown_links(&mut Links::default(), &mut terminal(input, 60))
            .into_iter()
            .map(|(url, _)| url)
            .collect()
    }

    /// `label` under an OSC 8 hyperlink to `uri`.
    fn osc_8(uri: &str, label: &str) -> String {
        format!("\x1b]8;;{uri}\x07{label}\x1b]8;;\x07")
    }

    /// The text under an OSC 8 hyperlink is no plain web address: a label
    /// that shows one opens the hyperlink's own or nothing, and ends the
    /// plain address it touches.
    #[test]
    fn an_osc_8_label_is_never_a_web_address_of_its_own() {
        let label = osc_8("https://good.test/real", "https://good.test/shown");
        assert_eq!(
            shown_links(&mut Links::default(), &mut terminal(&label, 60)),
            [("https://good.test/real".to_string(), vec![(0, 0, 23)])]
        );
        let glued = format!("https://a.test/x{}", osc_8("https://real.test/", "yz"));
        assert_eq!(
            shown_links(&mut Links::default(), &mut terminal(&glued, 60)),
            [
                ("https://a.test/x".to_string(), vec![(0, 0, 16)]),
                ("https://real.test/".to_string(), vec![(0, 16, 2)]),
            ]
        );
        assert!(
            opened(&osc_8("ftp://real.test/", "https://good.test")).is_empty(),
            "a hyperlink that does not open leaves its label no link"
        );
    }

    /// `ls --hyperlink` and ripgrep put a file's path under a `file:` URI:
    /// no web link, but the path it shows is a file's link as any other.
    #[test]
    fn an_osc_8_file_label_keeps_its_file_path_link() {
        let dir = folder("osc-file", &["src/main.rs"]);
        let label = "src/main.rs";
        let uri = format!("file://host{}/{label}", dir.display());
        let mut term = terminal(&osc_8(&uri, label), 60);
        let mut links = Links::in_folder(Some(dir.clone()));
        assert!(shown_links(&mut links, &mut term).is_empty(), "no web link");
        assert_eq!(links.spans.len(), 1, "{:?}", links.spans);
        assert_eq!(links.spans[0].path, dir.join(label));
        assert_eq!(links.spans[0].parts, [(0, 0, label.len())]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Asserts that `label` under a hyperlink to `uri` opens it, on every
    /// cell of the label.
    fn assert_label_opens(uri: &str, label: &str) {
        let links = shown_links(
            &mut Links::default(),
            &mut terminal(&osc_8(uri, label), 100),
        );
        let cells = vec![(0, 0, label.chars().count())];
        assert_eq!(links, [(uri.to_string(), cells)], "{label}");
    }

    fn assert_label_refused(uri: &str, label: &str) {
        let links = shown_links(
            &mut Links::default(),
            &mut terminal(&osc_8(uri, label), 100),
        );
        assert!(links.is_empty(), "{label}: {links:?}");
    }

    #[test]
    fn an_osc_8_label_naming_another_host_is_no_link() {
        for label in [
            "https://github.com/login",
            " https://github.com/login ",
            "HTTPS://GITHUB.COM/x",
            "https://user@github.com/",
            "https://evil.test:password@github.com/",
            "https://github.com@evil.test/",
            "https://user@evil.test/",
            "https://github.com/login \u{2197}",
            "sign in at https://github.com/login",
            "https://evil.test/ https://github.com/",
            "https://www.evil.test/",
            "ssh://github.com/x",
            "https://",
            "https:///login",
        ] {
            assert_label_refused("https://evil.test/", label);
        }
    }

    #[test]
    fn an_osc_8_label_of_plain_words_or_the_same_host_is_a_link() {
        let uri = "https://dest.test/x";
        for label in [
            uri,
            "click here",
            "dest.test",
            "https://dest.test/other",
            "HTTPS://DEST.test/other",
            "https://dest.test:8443/y",
            "https://dest.test/x \u{2197}",
            "(https://dest.test/x).",
            "https://dest.test/caf\u{e9}",
        ] {
            assert_label_opens(uri, label);
        }
    }

    #[test]
    fn prose_around_an_osc_8_labels_host_still_opens_it() {
        for label in [
            "Docs (https://dest.test)",
            "see https://dest.test, then",
            "is it \"https://dest.test\"?!",
            "<https://dest.test>.",
        ] {
            assert_label_opens("https://dest.test/", label);
        }
        for end in "\u{3001}\u{3002}\u{ff0c}\u{300d}\u{ff09}".chars() {
            let label = osc_8("https://dest.test/", &format!("https://dest.test{end}"));
            assert_eq!(opened(&label), ["https://dest.test/"], "{end}");
        }
    }

    #[test]
    fn an_osc_8_label_with_an_ipv6_host_opens_its_own() {
        let url = "http://[::1]:8080/path";
        assert_label_opens(url, url);
        assert_label_opens(url, "(http://[::1])");
        assert_label_refused(url, "http://[::2]:8080/path");
    }

    #[test]
    fn every_address_an_osc_8_label_shows_names_a_host() {
        assert_label_refused(
            "https://first.test/",
            "https://first.test/|https://second.test/",
        );
        let nested = "https://app.test/x?next=https://other.test/";
        assert_label_refused(nested, nested);
        let nested = "https://app.test/x?next=https://app.test/y";
        assert_label_opens(nested, nested);
    }

    #[test]
    fn a_trailing_root_dot_names_the_same_host() {
        assert_label_opens("https://dest.test./", "https://dest.test./");
        assert_label_opens("https://dest.test./", "https://dest.test/");
        assert_label_opens("https://dest.test/", "https://dest.test./");
    }

    #[test]
    fn an_osc_8_label_whose_host_goes_on_is_no_link() {
        let dest = "https://dest.test/";
        for label in [
            "https://dest.test\u{3002}example.org/",
            "https://dest.test\u{2502}https://github.com/",
            "a://dest.test/\u{2800}\u{2800}https://github.com/login",
            // U+3007 is a number: it is part of the host.
            "https://dest.test\u{3007}/",
            "https://dest.test_x.example.org/",
            "https://dest.test:x.example.org/",
        ] {
            let links = opened(&osc_8(dest, label));
            assert!(links.is_empty(), "{label}: {links:?}");
        }
    }

    #[test]
    fn a_zero_width_mark_does_not_hide_an_osc_8_labels_host() {
        for mark in ['\u{34f}', '\u{200d}', '\u{fe00}', '\u{301}'] {
            for label in [
                format!("https:/{mark}/github.com/login"),
                format!("https:{mark}//github.com/login"),
            ] {
                let links = opened(&osc_8("https://evil.test/", &label));
                assert!(links.is_empty(), "{label:?}: {links:?}");
            }
            // The same label on its own host opens, whatever its marks.
            let label = format!("https:/{mark}/dest.test/");
            let links = opened(&osc_8("https://dest.test/", &label));
            assert!(!links.is_empty(), "{label:?}");
            assert!(links.iter().all(|url| url == "https://dest.test/"));
        }
    }

    /// Hyperlinks that touch show as one text, whatever each opens.
    #[test]
    fn an_osc_8_label_over_several_destinations_is_read_whole() {
        let evil = |text: &str| osc_8("https://evil.test/a", text);
        for spoofed in [
            evil("https://") + &osc_8("https://evil.test/b", "github.com/login"),
            evil("https:/") + &osc_8("https://github.com/", "/github.com/login"),
            osc_8("https://github.com/", "https://git") + &evil("hub.com/login"),
            osc_8("https://github.com/", "https://github.com/") + &evil("login"),
            evil("https") + &osc_8("https://github.com/", "://github.com/login"),
        ] {
            let links = opened(&spoofed);
            assert!(links.is_empty(), "{spoofed:?}: {links:?}");
            let mut wrapped = terminal(&spoofed, 12);
            assert!(shown_links(&mut Links::default(), &mut wrapped).is_empty());
        }
        let (one, two) = ("https://one.test/", "https://two.test/");
        assert_eq!(
            opened(&(osc_8(one, "one") + &osc_8(two, "two"))),
            [one, two],
            "plain words that touch open their own"
        );
        assert_eq!(
            opened(&(osc_8(one, &format!("{one} ")) + &osc_8(two, two))),
            [one, two],
            "so do addresses a blank separates"
        );
    }

    #[test]
    fn a_spoofed_osc_8_label_over_a_soft_wrap_is_no_link_on_either_row() {
        let spoofed = osc_8("https://evil.test/", "https://github.com/login");
        let mut term = terminal(&spoofed, 12);
        assert!(shown_links(&mut Links::default(), &mut term).is_empty());
        // The same wrap on the destination's own host is one link over both.
        let honest = osc_8("https://github.com/", "https://github.com/login");
        let mut term = terminal(&honest, 12);
        assert_eq!(
            shown_links(&mut Links::default(), &mut term),
            [(
                "https://github.com/".to_string(),
                vec![(0, 0, 12), (1, 0, 12)]
            )]
        );
    }

    /// The rows out of the view may name a host the rest of the label does
    /// not show.
    #[test]
    fn an_osc_8_label_the_view_cuts_is_no_link() {
        // Rows of 20: the label over the first two, then three more.
        let label = "https://github.com/ sign in";
        let input = format!("{}\r\n\r\n\r\n", osc_8("https://evil.test/", label));
        let mut term = terminal(&input, 20);
        assert!(scrolled(&mut term, 1).is_empty(), "whole, and spoofed");
        assert!(scrolled(&mut term, 0).is_empty(), "`sign in` alone");
        let input = format!(
            "a\r\nb\r\nc\r\n{}\r\n\r\n\r\n",
            osc_8(
                "https://evil.test/",
                "sign in right now at https://github.com/"
            )
        );
        let mut term = terminal(&input, 20);
        assert!(scrolled(&mut term, 4).is_empty(), "its first row alone");
        // One that ends before the edge is whole, though its line goes on.
        let input = format!(
            "a\r\nb\r\nc\r\n{} and more words after\r\n\r\n\r\n",
            osc_8("https://dest.test/", "click")
        );
        let mut term = terminal(&input, 20);
        assert_eq!(scrolled(&mut term, 4), ["https://dest.test/"]);
    }

    #[test]
    fn concealed_cells_around_a_spoofed_osc_8_url_do_not_hide_it() {
        for label in [
            "\x1b[8mx\x1b[28mhttps://github.com/login",
            "https://evil.test/\x1b[8mxxx\x1b[28mhttps://github.com/login",
        ] {
            let links = opened(&osc_8("https://evil.test/", label));
            assert!(links.is_empty(), "{label:?}");
        }
        // What is concealed shows no host.
        let label = "click\x1b[8m https://github.com\x1b[28m";
        assert_eq!(
            opened(&osc_8("https://evil.test/", label)),
            ["https://evil.test/"]
        );
    }

    #[test]
    fn an_osc_8_label_split_into_ids_is_read_whole() {
        let part =
            |id: &str, uri: &str, text: &str| format!("\x1b]8;id={id};{uri}\x07{text}\x1b]8;;\x07");
        let evil = "https://evil.test/";
        let spoofed = part("one", evil, "https://") + &part("two", evil, "github.com/login");
        assert!(opened(&spoofed).is_empty());
        // A run that shows nothing beside one that does stays no link.
        let beside = part("one", evil, "Go") + &part("two", evil, "   ");
        assert_eq!(
            shown_links(&mut Links::default(), &mut terminal(&beside, 60)),
            [(evil.to_string(), vec![(0, 0, 2)])]
        );
    }

    #[test]
    fn an_osc_8_label_that_shows_nothing_is_no_link() {
        for label in [
            "   ",
            "\x1b[8mhidden\x1b[28m",
            " \x1b[8mhidden\x1b[28m",
            "\u{10EEEE}\u{10EEEE}",
            "\u{2800}\u{2800}",
            "\u{2800}\u{34f} \u{3000}",
        ] {
            let links = opened(&osc_8("https://dest.test/x", label));
            assert!(links.is_empty(), "{label:?}");
        }
    }

    /// The web links of `term` scrolled back `offset` rows.
    fn scrolled(term: &mut Crosswords<Listener>, offset: i32) -> Vec<String> {
        term.scroll_display(Scroll::Bottom);
        term.scroll_display(Scroll::Delta(offset));
        assert_eq!(term.display_offset(), offset as usize);
        shown_links(&mut Links::default(), term)
            .into_iter()
            .map(|(url, _)| url)
            .collect()
    }

    #[test]
    fn a_url_that_goes_on_below_the_view_is_no_link() {
        // Rows of 20: a, b, c, the address over three, then three more.
        let url = format!("https://good.test/{}", "a".repeat(32));
        let mut term = terminal(&format!("a\r\nb\r\nc\r\n{url}\r\n\r\n\r\n"), 20);
        assert_eq!(scrolled(&mut term, 3), [url], "whole in the view");
        assert!(scrolled(&mut term, 4).is_empty(), "its last row is below");
        assert!(scrolled(&mut term, 5).is_empty(), "its last two are");
        // The line goes on below, the address does not.
        let mut term = terminal(
            "a\r\nb\r\nc\r\nhttps://good.test/a and more\r\n\r\n\r\n",
            20,
        );
        assert_eq!(scrolled(&mut term, 4), ["https://good.test/a"]);
        // What prose trims at the edge may be the address's own.
        let mut term = terminal("a\r\nb\r\nc\r\nhttps://good.test/a.html\r\n\r\n\r\n", 20);
        assert!(scrolled(&mut term, 4).is_empty());
    }

    #[test]
    fn a_url_inside_one_that_starts_above_the_view_is_no_link() {
        let (outer, inner) = ("https://out.test/?u=", "https://in.test/a");
        let mut term = terminal(&format!("{outer}{inner}\r\n\r\n\r\n"), 20);
        assert_eq!(scrolled(&mut term, 1), [format!("{outer}{inner}")]);
        assert!(scrolled(&mut term, 0).is_empty(), "the rest of another");
        // The line starts above, the address does not.
        let mut term = terminal("twenty letters here, x https://a.test\r\n\r\n\r\n", 20);
        assert_eq!(scrolled(&mut term, 0), ["https://a.test"]);
    }

    /// A concealed cell (SGR 8) shows nothing, so it is a blank: its text is
    /// in no address, and concealing a shown address takes its link.
    #[test]
    fn concealed_cells_never_join_a_url() {
        let conceal = |text: &str| format!("\x1b[8m{text}\x1b[28m");
        let url = "https://good.test/a";
        assert_eq!(opened(&format!("{url}{}", conceal("evil"))), [url]);
        assert_eq!(
            opened(&format!("{url}{}b", conceal("evil"))),
            [url],
            "nor what stands after the gap"
        );
        assert!(opened(&conceal(url)).is_empty());

        let (mut links, mut term) = (Links::default(), terminal(url, 60));
        assert_eq!(shown_links(&mut links, &mut term).len(), 1);
        write(&mut term, &format!("\r{}", conceal(url)));
        assert!(
            shown_links(&mut links, &mut term).is_empty(),
            "the same text, now concealed, is read again"
        );
    }

    #[test]
    fn a_url_with_a_combining_mark_opens_as_shown() {
        let url = "https://x.test/cafe\u{301}/b";
        assert_eq!(
            shown_links(&mut Links::default(), &mut terminal(url, 60)),
            [(url.to_string(), vec![(0, 0, 21)])],
            "the mark takes no cell"
        );
        let last = "https://x.test/cafe\u{301}";
        assert_eq!(
            shown_links(&mut Links::default(), &mut terminal(last, 60)),
            [(last.to_string(), vec![(0, 0, 19)])]
        );
        assert!(
            opened("https://x\u{301}.test/").is_empty(),
            "a host with a mark is not the host without it"
        );
    }

    /// The scan reads 2049 characters after the scheme.
    #[test]
    fn a_url_the_length_cap_cuts_before_a_mark_is_no_link() {
        // With the `e` after it, exactly 2049.
        let short = format!("https://x.test/{}", "a".repeat(2049 - 8));
        assert_eq!(web_shown(&format!("{short}e")), [format!("{short}e")]);
        assert!(web_shown(&format!("{short}e\u{301}")).is_empty());
        assert!(web_shown(&format!("{short}e\u{301}\u{302}/b")).is_empty());
        let whole = format!("{}e\u{301}", &short[..short.len() - 1]);
        assert_eq!(
            web_shown(&whole),
            std::slice::from_ref(&whole),
            "the mark fits"
        );
    }

    /// The same cells in the same order on rows of another width put a link
    /// elsewhere.
    #[test]
    fn a_link_moves_when_only_the_row_width_changes() {
        let url = "https://a.test";
        let mut links = Links::default();
        let mut narrow = sized_terminal(&format!("\x1b[2;1H{url}"), 20, 4);
        assert_eq!(
            shown_links(&mut links, &mut narrow),
            [(url.to_string(), vec![(1, 0, 14)])]
        );
        let mut wide = sized_terminal(&format!("\x1b[1;21H{url}"), 40, 2);
        assert_eq!(
            shown_links(&mut links, &mut wide),
            [(url.to_string(), vec![(0, 20, 14)])]
        );
    }

    #[test]
    fn a_web_link_needs_a_lowercase_scheme() {
        assert_web_link("https://x.test");
        assert_web_link("http://x.test/a?b=c#d");
        for url in ["HTTPS://x.test", "Http://x.test", "hTTps://x.test/a"] {
            assert_no_web_link(url);
        }
    }

    #[test]
    fn an_idn_host_is_a_web_link_only_as_punycode() {
        assert_web_link("https://xn--mnchen-3ya.example/a");
        assert_no_web_link("https://m\u{fc}nchen.example/a");
        // A Cyrillic `a` that passes for the Latin one.
        assert_no_web_link("https://\u{430}pple.com/");
    }

    #[test]
    fn a_web_address_with_userinfo_is_no_link() {
        for url in [
            "http://user@x.test",
            "https://user:pass@x.test/a",
            "https://good.test@evil.test/",
        ] {
            assert_no_web_link(url);
        }
        assert_web_link("https://x.test/@user");
    }

    #[test]
    fn a_web_address_with_a_malformed_port_or_host_is_no_link() {
        assert_web_link("http://localhost:8080/a");
        assert_web_link("http://x.test:65535/");
        for url in [
            "http://x.test:/a",
            "http://x.test:+80/a",
            "http://x.test:80a/a",
            "http://x.test:65536/a",
            "http://x.test:80:80/a",
            "http:///a",
            "http://:80/a",
        ] {
            assert_no_web_link(url);
        }
    }

    #[test]
    fn a_bracketed_ipv6_host_is_a_web_link() {
        assert_web_link("http://[::1]:8080/");
        assert_web_link("http://[::1]/a");
        for url in [
            "http://[::1]foo/a",
            "http://[::1]:x/a",
            "http://[nope]/a",
            "http://[::1/a",
        ] {
            assert_no_web_link(url);
        }
    }

    #[test]
    fn an_osc_8_link_to_a_non_web_destination_is_no_link() {
        for url in [
            "ftp://e.com/f",
            "mailto:a@e.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "--flag",
            "",
            "https://e.com/a b",
            "https://e.com/\u{7}",
        ] {
            assert!(!opens_in_browser(url), "{url:?}");
            assert!(web_targets(url).1.is_empty(), "{url:?}");
        }
    }

    /// PR #1310, round 3: a word and a colon before a path is no URL
    /// scheme, be it the row's first word or not (`label: src/main.rs`,
    /// `error: src/err.rs`, `warning: src/warn.rs`, `absoluta: C:\x`):
    /// a scheme is the path's own word (`psql:/a.sql:12`).
    #[test]
    fn a_word_and_a_colon_before_a_path_is_no_url_scheme() {
        let cwd = folder("prefix", &["src/main.rs", "src/err.rs", "src/warn.rs"]);
        for (text, path) in [
            ("label: src/main.rs", "src/main.rs"),
            ("error: src/err.rs", "src/err.rs"),
            ("warning: src/warn.rs", "src/warn.rs"),
        ] {
            assert_eq!(linked(text, &cwd), [cwd.join(path)], "{text:?}");
            assert_eq!(linked(&format!("01 {text}"), &cwd), [cwd.join(path)]);
        }
        assert_eq!(shown(r"absoluta: C:\x\src\main.rs"), [r"C:\x\src\main.rs"]);
        assert_eq!(
            shown(r"x absoluta: C:\x\src\main.rs"),
            [r"C:\x\src\main.rs"]
        );
        assert_eq!(shown("psql:/a.sql:12"), Vec::<String>::new());
        std::fs::remove_dir_all(&cwd).unwrap();
    }

    /// S5 (mouse-hyperlinks): the punctuation around a path separates bare
    /// names too: a middle dot, a bar, brackets, quotes and a `>`.
    #[test]
    fn bare_names_glued_to_the_punctuation_around_a_path_are_their_own() {
        assert_eq!(shown("x·f.rs|g.rs > h.rs"), ["f.rs", "g.rs", "h.rs"]);
    }

    /// PR #1310, round 3: a path on another machine is never asked of the
    /// disk by a scan, be it a raw UNC root (`\\host\share\a.rs`,
    /// `//host/share/a.rs`), its NT form on Windows (`\??\UNC\host\share`)
    /// or one a decoded `file:` URI names: a link's
    /// automatic lookup is no consent to reach a network host, which may
    /// answer with an authentication request. Only a click may read it.
    #[test]
    fn a_network_path_is_not_asked_of_the_disk() {
        let home = folder("network", &["a.rs", "a b.rs"]);
        let slashes = home.to_string_lossy().replace('\\', "/");
        // A UNC root that names a file the disk has: without the rule the
        // scan would read it and make it a link.
        let doubles = format!("/{slashes}/a.rs");
        let encoded = |text: &str| {
            text.bytes()
                .map(|b| match b {
                    b'\\' => "%5C".to_string(),
                    b'/' => "%2F".to_string(),
                    _ => (b as char).to_string(),
                })
                .collect::<String>()
        };
        let texts = [
            r"\\host\share\a.rs".to_string(),
            doubles.clone(),
            format!("file:{}", encoded(&doubles)),
        ];
        for text in &texts {
            assert!(linked(text, &home).is_empty(), "{text:?} is no link");
        }
        // On Windows, the same file through this computer's own share. The
        // scan splits a path at `C$`, so the rule is asked directly.
        if let Some((drive, rest)) = slashes.split_once(":/") {
            let share = PathBuf::from(format!(r"\\localhost\{drive}$\{rest}\a.rs"));
            assert!(on_disk(share, None).is_none(), "the share is not read");
        }
        // The NT prefix opens the whole namespace, shares included, with a
        // single leading separator. Its drive form names a file the disk
        // has, and only quotes make a reading that keeps the `??`. The
        // drive-rooted tails the same text also reads as are local paths.
        if cfg!(windows) {
            let nt = format!(r"\??\{}\a b.rs", slashes.replace('/', "\\"));
            let links = linked(&format!("\"{nt}\""), &home);
            assert!(!links.contains(&PathBuf::from(&nt)), "{nt:?} is no link");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_path_is_still_a_link() {
        let home = folder("drive", &["a.rs", "a b.rs"]);
        let back = home.to_string_lossy().replace('/', "\\");
        let forward = back.replace('\\', "/");
        for (text, file) in [
            (format!(r"{back}\a.rs"), "a.rs"),
            (format!("{forward}/a.rs"), "a.rs"),
            (format!(r#""{back}\a b.rs""#), "a b.rs"),
        ] {
            assert_eq!(linked(&text, &home), [home.join(file)], "{text:?}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S11: a bare name is a candidate only with a dot, 2 to 100 characters.
    #[test]
    fn a_bare_name_needs_a_dot() {
        assert_eq!(shown("readme.txt"), ["readme.txt"]);
        // S3: a known bare name without a dot is a reading.
        assert_eq!(shown("Makefile"), ["Makefile"]);
        assert_eq!(shown("a"), Vec::<String>::new());
        assert_eq!(shown("see notes.md:3 now"), ["notes.md:3"]);
    }

    /// S11: a bare name is a link when it exists, also on a row with no
    /// separator (which is not scanned for paths with one).
    #[test]
    fn a_bare_name_that_exists_is_a_link_on_a_row_without_a_separator() {
        let dir = folder("bare", &["readme.txt", "Makefile"]);
        assert_eq!(linked("readme.txt", &dir), [dir.join("readme.txt")]);
        assert_eq!(linked("Makefile", &dir), [dir.join("Makefile")]);
        assert_eq!(linked("see readme.txt", &dir), [dir.join("readme.txt")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_candidates_that_exist_are_links() {
        let dir = folder("exists", &["src/main.rs", "notes/", "page.html"]);
        let text = "error at src/main.rs:12 (also nope/missing.rs), in notes/ and page.html";
        let got = linked(text, &dir);
        assert_eq!(
            got,
            [
                dir.join("src/main.rs"),
                // A folder as the shell lists it, with its slash.
                dir.join("notes/"),
                dir.join("page.html"),
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_without_the_shell_folder_has_no_relative_links() {
        let dir = folder("nocwd", &["main.rs"]);
        let other = folder("nocwd-other", &[]);
        assert_eq!(linked("main.rs", &other), Vec::<PathBuf>::new());
        assert_eq!(linked("main.rs", &dir), [dir.join("main.rs")]);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S14 (orca-hyperlinks T1): a relative path is read in the folders in
    /// order, the foreground program's first; a file two have is the first
    /// folder's.
    #[test]
    fn a_relative_path_links_in_the_first_folder_that_has_it() {
        let here = folder("ordered-here", &["src/main.rs", "shared.txt"]);
        let there = folder("ordered-there", &["docs/guide.md", "shared.txt"]);
        let folders = vec![here.clone(), there.clone()];
        let mut seen = Seen::blocking();
        let found = spans(
            &[line("src/main.rs, docs/guide.md and shared.txt")],
            &folders,
            None,
            None,
            &mut seen,
        );
        assert_eq!(
            found
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [
                here.join("src/main.rs"),
                there.join("docs/guide.md"),
                here.join("shared.txt"),
            ]
        );
        std::fs::remove_dir_all(&here).unwrap();
        std::fs::remove_dir_all(&there).unwrap();
    }

    #[test]
    fn a_tilde_path_links_under_the_home_folder() {
        let home = folder("home", &["notes.txt"]);
        let mut seen = Seen::blocking();
        let spans = spans(
            &[line("~/notes.txt")],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
            None,
            Some(&home),
            &mut seen,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].path, home.join("notes.txt"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_path_folded_over_a_soft_wrap_is_one_link_with_a_run_per_row() {
        let dir = folder("wrap", &["ab/cd.rs"]);
        // "ab/" ends row 0 at its last cell; "cd.rs" starts row 1.
        let folded = LogicalLine {
            text: "xx ab/cd.rs".chars().collect(),
            cells: vec![
                (0, 0, 1),
                (0, 1, 1),
                (0, 2, 1),
                (0, 3, 1),
                (0, 4, 1),
                (0, 5, 1),
                (1, 0, 1),
                (1, 1, 1),
                (1, 2, 1),
                (1, 3, 1),
                (1, 4, 1),
            ],
            hyperlinks: vec![None; 11],
            cut_above: false,
            cut_below: false,
        };
        let mut seen = Seen::blocking();
        let spans = spans(&[folded], std::slice::from_ref(&dir), None, None, &mut seen);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].path, dir.join("ab/cd.rs"));
        assert_eq!(spans[0].parts, [(0, 3, 3), (1, 0, 5)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The width of the rows `two_rows` builds.
    const WIDTH: usize = 100;

    /// Two rows of single-cell characters, each padded with spaces to
    /// `WIDTH` columns: what a TUI leaves when it wraps a line itself.
    fn two_rows(first: &str, rest: &str) -> [LogicalLine; 2] {
        [row(first, 0), row(rest, 1)]
    }

    /// A row `index` of `text` then spaces, `WIDTH` single cells in all.
    fn row(text: &str, index: usize) -> LogicalLine {
        LogicalLine {
            text: format!("{text:<width$}", width = WIDTH).chars().collect(),
            cells: (0..WIDTH).map(|col| (index, col, 1)).collect(),
            hyperlinks: vec![None; WIDTH],
            cut_above: false,
            cut_below: false,
        }
    }

    /// S5: a path a TUI wrapped itself, so with no wrap flag: the row's text
    /// ends well before the last column (a label sits to its right) and the
    /// next starts with the same gutter (`' `), not with a space. The
    /// link covers the path's parts on both rows, not the gutter.
    #[test]
    fn a_path_a_tui_wrapped_itself_is_one_link_over_both_rows() {
        let home = folder(
            "tuwrapped",
            &["Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs"],
        );
        let first = " ▎ ~/Dev/github/gentle-shell-gpui/crates/app/src/features/termin";
        let tail = "al/mod.rs";
        for at in [668, 6356] {
            let rest = format!(" ▎ {tail}:{at}-{}", at + 29);
            let mut seen = Seen::blocking();
            let spans = spans(
                &[row(&format!("{first}  ctrl+o to expand"), 0), row(&rest, 1)],
                std::slice::from_ref(&PathBuf::from("/nowhere")),
                None,
                Some(&home),
                &mut seen,
            );
            assert_eq!(spans.len(), 1, "the path over two rows is one link");
            assert_eq!(
                spans[0].path,
                home.join("Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs")
            );
            assert_eq!(spans[0].line, Some(at));
            assert_eq!(
                spans[0].parts,
                [
                    (0, 3, first.chars().count() - 3),
                    (1, 3, rest.chars().count() - 3)
                ],
                "the path's parts, from after the gutter of each row"
            );
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S5: the wrap falls after the colon of a line suffix (`links.rs:` then
    /// `176-310`): the colon is no separator there, the suffix completes on
    /// the lower row and the link is one over both rows.
    #[test]
    fn a_line_suffix_split_after_its_colon_is_one_link() {
        let home = folder(
            "tucolon",
            &["Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/links.rs"],
        );
        let first = " ▎ ~/Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/links.rs:";
        let rest = " ▎ 176-310";
        let mut seen = Seen::blocking();
        let spans = spans(
            &[row(first, 0), row(rest, 1)],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
            None,
            Some(&home),
            &mut seen,
        );
        assert_eq!(spans.len(), 1, "the path over two rows is one link");
        assert_eq!(
            spans[0].path,
            home.join("Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/links.rs")
        );
        assert_eq!(spans[0].line, Some(176));
        assert_eq!(
            spans[0].parts,
            [
                (0, 3, first.chars().count() - 3),
                (1, 3, rest.chars().count() - 3)
            ],
            "the colon belongs to the upper part"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S5: the same condition over three rows, each behind the gutter: the
    /// path is one link on all, gutter cells aside.
    #[test]
    fn a_path_over_three_rows_that_touch_is_one_link() {
        let home = folder(
            "threerows",
            &["Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs"],
        );
        let path = "~/Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs";
        let (a, b, c) = (&path[..25], &path[25..50], &path[50..]);
        let lines = [
            row(&format!(" ▎ {a}"), 0),
            row(&format!(" ▎ {b}"), 1),
            row(&format!(" ▎ {c}"), 2),
        ];
        let mut seen = Seen::blocking();
        let spans = spans(
            &lines,
            std::slice::from_ref(&PathBuf::from("/nowhere")),
            None,
            Some(&home),
            &mut seen,
        );
        assert_eq!(spans.len(), 1, "the path over three rows is one link");
        assert_eq!(spans[0].path, home.join(&path[2..]));
        assert_eq!(
            spans[0].parts,
            [(0, 3, 25), (1, 3, 25), (2, 3, path.len() - 50)],
            "a run per row, from after its gutter"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S5: a row after a two-row path's end offers its own reading too; the
    /// shorter continuation is tried first, so `src/ma`, `in.rs`, `done.rs`
    /// links `src/main.rs`, and a genuine three-row path (`src/ma`, `in/do`,
    /// `ne.rs`) still is one link.
    #[test]
    fn a_shorter_continuation_is_tried_before_a_longer_one() {
        let lines = [row("src/ma", 0), row("in.rs", 1), row("done.rs", 2)];
        let dir = folder("shorter", &["src/main.rs"]);
        let mut seen = Seen::blocking();
        let joined = spans(&lines, std::slice::from_ref(&dir), None, None, &mut seen);
        assert_eq!(
            joined
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("src/main.rs")]
        );
        assert_eq!(joined[0].parts, [(0, 0, 6), (1, 0, 5)]);
        std::fs::remove_dir_all(&dir).unwrap();

        let dir = folder("shorter-three", &["src/main/done.rs"]);
        let lines = [row("src/ma", 0), row("in/do", 1), row("ne.rs", 2)];
        let mut seen = Seen::blocking();
        let whole = spans(&lines, std::slice::from_ref(&dir), None, None, &mut seen);
        assert_eq!(
            whole
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("src/main/done.rs")]
        );
        assert_eq!(whole[0].parts, [(0, 0, 6), (1, 0, 5), (2, 0, 5)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S4 (PR #1310, round 2): a continuation holding a letter above ASCII
    /// (`a/\u{754c}`) is joined by its characters: a byte offset cut inside
    /// the letter would panic in the frame.
    #[test]
    fn a_joined_path_whose_continuation_holds_a_multibyte_letter_is_read_by_its_characters() {
        let dir = folder("multibyte", &["src/maa/\u{754c}"]);
        let joined = |first: &str, rest: &str| {
            let mut seen = Seen::blocking();
            spans(
                &[row(first, 0), row(rest, 1)],
                std::slice::from_ref(&dir),
                None,
                None,
                &mut seen,
            )
        };
        assert!(joined("src/mb", "a/\u{754c}").is_empty(), "no such path");
        let spans = joined("src/ma", "a/\u{754c}");
        assert_eq!(
            spans
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("src/maa/\u{754c}")]
        );
        assert_eq!(spans[0].parts, [(0, 0, 6), (1, 0, 3)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S3 (PR #1310, round 2): a hard wrap is joined over at most
    /// `MAX_JOINED_ROWS` rows (and each row's own reading is one candidate
    /// more), so the candidates a frame asks of the disk stay bounded by its
    /// rows, not by their squares.
    #[test]
    fn a_hard_wrap_joins_a_bounded_number_of_rows() {
        let dir = folder("bound", &[]);
        let mut lines = vec![row("src/ma", 0)];
        lines.extend((1..=100).map(|at| row(&format!("d{at}/x"), at)));
        let mut seen = Seen::default();
        spans(&lines, std::slice::from_ref(&dir), None, None, &mut seen);
        let batch = seen.batch();
        assert!(
            batch.len() <= lines.len() * (MAX_JOINED_ROWS + 1),
            "{} candidates asked",
            batch.len()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S5: rows behind different gutters: none is skipped, so the join is
    /// tried with the lower row's first word, and the disk decides. A gutter
    /// that is a separator (`>` ) leaves the path as that word: a link. One
    /// that is not (`\u{258e}` after `\u{2502}`) makes no path: no link.
    #[test]
    fn two_rows_behind_different_gutters_join_with_the_lower_rows_first_word() {
        let home = folder(
            "twogutters",
            &["Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs"],
        );
        let first = "\u{2502} ~/Dev/github/gentle-shell-gpui/crates/app/src/features/termin";
        let over = |rest: &str| {
            let mut seen = Seen::blocking();
            spans(
                &[row(first, 0), row(rest, 1)],
                std::slice::from_ref(&PathBuf::from("/nowhere")),
                None,
                Some(&home),
                &mut seen,
            )
        };
        assert!(
            over("\u{258e} al/mod.rs:668-697").is_empty(),
            "the gutter is no path's start: no link"
        );
        let spans = over("> al/mod.rs:668-697");
        assert_eq!(
            spans.len(),
            1,
            "the lower row's first word completes the path"
        );
        assert_eq!(spans[0].line, Some(668));
        assert_eq!(
            spans[0].parts,
            [
                (0, 2, first.chars().count() - 2),
                (1, 2, "al/mod.rs:668-697".len())
            ]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S7: a row below another line that starts with a non-ASCII letter
    /// (`éè/a.rs`) is no gutter glued to its text: nothing is skipped and no
    /// reversed range is read; the disk says the rest, as for any reading.
    #[test]
    fn a_row_starting_with_a_non_ascii_letter_is_no_glued_gutter() {
        let lines = [row("see src/ma", 0), row("éè/a.rs", 1)];
        let missing = folder("nongutter", &[]);
        let mut seen = Seen::blocking();
        assert!(
            spans(
                &lines,
                std::slice::from_ref(&missing),
                None,
                None,
                &mut seen
            )
            .is_empty()
        );
        std::fs::remove_dir_all(&missing).unwrap();

        let dir = folder("nongutter-hit", &["éè/a.rs"]);
        let mut seen = Seen::blocking();
        let spans = spans(&lines, std::slice::from_ref(&dir), None, None, &mut seen);
        assert_eq!(
            spans
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("éè/a.rs")]
        );
        assert_eq!(spans[0].parts, [(1, 0, 7)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S5: two rows that touch but make no path on disk stay two lines:
    /// the false join is not a link, and a path the first row really ends
    /// with still is one.
    #[test]
    fn two_full_rows_that_make_no_path_are_not_a_link() {
        let dir = folder("tworows", &["src/main.rs"]);
        let over = |first: &str, rest: &str| {
            let mut seen = Seen::blocking();
            spans(
                &two_rows(first, rest),
                std::slice::from_ref(&dir),
                None,
                None,
                &mut seen,
            )
        };
        assert!(
            over("x/nowhere/and/more.rs", "still/nowhere.rs").is_empty(),
            "a false join is not a link"
        );
        let spans = over("see src/main.rs", "here and more");
        assert_eq!(
            spans
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("src/main.rs")]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S5: the header row of a bordered card: the path stands between spaces,
    /// inside the border, with `+ write` to its left and `(29 lines)` to its
    /// right; the link is the path alone, on its own cells.
    #[test]
    fn a_path_in_the_header_row_of_a_bordered_card_is_one_link_on_its_cells() {
        let home = folder(
            "bordered",
            &["Dev/github/gentle-shell-gpui/tmp/trace-remove.mjs"],
        );
        let path = "~/Dev/github/gentle-shell-gpui/tmp/trace-remove.mjs";
        let text = format!("╭─ + write {path} (29 lines) ─────────── ctrl+o to expand ╮");
        let mut seen = Seen::blocking();
        let spans = spans(
            &[line(&text)],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
            None,
            Some(&home),
            &mut seen,
        );
        assert_eq!(spans.len(), 1, "the path alone is a link");
        assert_eq!(
            spans[0].path,
            home.join("Dev/github/gentle-shell-gpui/tmp/trace-remove.mjs")
        );
        assert_eq!(spans[0].line, None);
        let from = text.split(path).next().unwrap().chars().count();
        assert_eq!(spans[0].parts, [(0, from, path.chars().count())]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_link_opens_in_the_viewer_the_browser_or_the_file_manager() {
        let file = |path: &str, line: Option<u32>, dir: bool| LinkSpan {
            path: PathBuf::from(path),
            line,
            dir,
            system: true,
            web: None,
            parts: Vec::new(),
        };
        assert_eq!(
            file("a/b.rs", Some(42), false).target(),
            Target::Viewer {
                path: PathBuf::from("a/b.rs"),
                line: Some(42)
            }
        );
        assert_eq!(
            file("a/b.html", None, false).target(),
            Target::System(PathBuf::from("a/b.html"))
        );
        assert_eq!(
            file("a/B.HTM", None, false).target(),
            Target::System(PathBuf::from("a/B.HTM"))
        );
        assert_eq!(
            file("a/notes", None, true).target(),
            Target::Reveal(PathBuf::from("a/notes"))
        );
    }

    /// A temporary git repository holding `files`, or `None` without `git`
    /// (the test skips with a message).
    fn repository(name: &str, files: &[&str]) -> Option<PathBuf> {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skip: git is not on PATH");
            return None;
        }
        let dir = folder(name, files);
        let init = std::process::Command::new("git")
            .current_dir(&dir)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success(), "git init");
        Some(dir)
    }

    /// S6: a diff's `a/` and `b/` paths are read against the repository's
    /// root: from the root, and from a subfolder of the repository that
    /// does not hold the path (the point of the step); the same from `---`
    /// and `+++`; a line suffix is kept; a path without a prefix is read as
    /// is.
    #[test]
    fn a_git_diff_header_links_its_paths_at_the_repository_root() {
        let Some(root) = repository("diffroot", &["src/main.rs", "crates/app/src/lib.rs"]) else {
            return;
        };
        let file = root.join("src/main.rs");
        assert_eq!(
            linked_at("diff --git a/src/main.rs b/src/main.rs", &root, Some(&root)),
            [file.clone(), file.clone()]
        );
        let sub = root.join("crates/app");
        assert_eq!(
            linked_at("diff --git a/src/main.rs b/src/main.rs", &sub, Some(&root)),
            [file.clone(), file.clone()],
            "the pane's folder does not hold the path: the root does"
        );
        for text in ["--- a/src/main.rs", "+++ b/src/main.rs", "--- src/main.rs"] {
            assert_eq!(
                linked_at(text, &sub, Some(&root)),
                std::slice::from_ref(&file),
                "{text}"
            );
        }
        let mut seen = Seen::blocking();
        let spans = spans(
            &[line("+++ b/src/main.rs:12")],
            std::slice::from_ref(&sub),
            Some(&root),
            None,
            &mut seen,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].path.clone(), spans[0].line), (file, Some(12)));
        // Under the pane's folder alone the same words name nothing.
        assert_eq!(
            linked_at("diff --git a/src/main.rs b/src/main.rs", &sub, None),
            Vec::<PathBuf>::new()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// S6: a rename or copy header links each of its two files, from a
    /// subfolder of the repository.
    #[test]
    fn a_rename_header_links_each_file() {
        let Some(root) = repository("rename", &["old/name.rs", "new/name.rs"]) else {
            return;
        };
        let sub = root.join("crates");
        std::fs::create_dir_all(&sub).unwrap();
        for (text, file) in [
            ("rename from old/name.rs", "old/name.rs"),
            ("rename to new/name.rs", "new/name.rs"),
            ("copy from old/name.rs", "old/name.rs"),
            ("copy to new/name.rs", "new/name.rs"),
        ] {
            assert_eq!(
                linked_at(text, &sub, Some(&root)),
                [root.join(file)],
                "{text}"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// S4: a rename or copy header names a path relative to the repository's
    /// root with no artificial prefix: `rename from a/name.rs` is
    /// `a/name.rs`, not the root's `name.rs`; an ordinary header still loses
    /// its `a/`.
    #[test]
    fn a_rename_header_keeps_a_real_directory_prefix() {
        let Some(root) = repository("renameprefix", &["a/name.rs", "name.rs"]) else {
            return;
        };
        for header in ["rename from ", "rename to ", "copy from ", "copy to "] {
            let text = format!("{header}a/name.rs");
            assert_eq!(
                linked_at(&text, &root, Some(&root)),
                [root.join("a/name.rs")],
                "{text}"
            );
        }
        assert_eq!(
            linked_at("--- a/name.rs", &root, Some(&root)),
            [root.join("name.rs")]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// S6: a diff's path that exists neither under the pane's folders nor
    /// at the root is no link; outside a repository (a plain folder) a diff
    /// header makes none, and no folder of a plain tree has a root.
    #[test]
    fn a_diff_path_that_exists_nowhere_is_no_link_and_no_repository_makes_none() {
        let Some(root) = repository("diffmissing", &["src/main.rs"]) else {
            return;
        };
        for text in [
            "diff --git a/missing.rs b/missing.rs",
            "--- a/missing.rs",
            "rename to gone.rs",
        ] {
            assert_eq!(
                linked_at(text, &root, Some(&root)),
                Vec::<PathBuf>::new(),
                "{text}"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();

        let plain = folder("nogit", &["src/main.rs"]);
        let sub = plain.join("src");
        assert_eq!(repository_root(&sub), None);
        assert_eq!(
            linked_at("diff --git a/src/main.rs b/src/main.rs", &sub, None),
            Vec::<PathBuf>::new()
        );
        std::fs::remove_dir_all(&plain).unwrap();
    }

    /// S7 (PR #1310, round 4): the repository root of a folder written
    /// under a UNC root is none: its `.git` entries are network paths,
    /// which a scan asks the disk for none of.
    #[test]
    fn the_repository_root_of_a_network_folder_is_sought_nowhere() {
        assert_eq!(repository_root(Path::new(r"\\host\share\repo\src")), None);
        assert_eq!(repository_root(Path::new("//host/share/repo/src")), None);
    }

    /// S6: the repository root of a folder is found by the `.git` entry, the
    /// topmost one: a subfolder's root is the repository's, and a repository
    /// inside another yields the outer one.
    #[test]
    fn the_repository_root_is_the_topmost_folder_holding_git() {
        let Some(root) = repository("rootfind", &[]) else {
            return;
        };
        assert_eq!(repository_root(&root), Some(root.clone()));
        let sub = root.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(repository_root(&sub), Some(root.clone()));
        let inner = root.join("a/inner");
        std::fs::create_dir_all(&inner).unwrap();
        let init = std::process::Command::new("git")
            .current_dir(&inner)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success(), "git init");
        assert_eq!(repository_root(&inner), Some(root.clone()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// S6: a diff header's path is one reading, in the repo-root bucket
    /// alone: the separator regex's reading of the same words yields to it,
    /// so the link is one, also when a folder `a/` at the root holds the path
    /// too. A path that is not in a header stays a reading as written.
    #[test]
    fn a_diff_headers_path_is_one_reading_in_the_repo_root_bucket_alone() {
        let chars: Vec<char> = "diff --git a/src/main.rs b/src/main.rs".chars().collect();
        let readings = cut(&chars);
        assert_eq!(readings.paths, Vec::<(usize, usize)>::new());
        assert_eq!(readings.repo_root, [(13, 24), (27, 38)]);
        let chars: Vec<char> = "rename from name.rs".chars().collect();
        assert_eq!(cut(&chars).repo_root, [(12, 19)]);
        for text in ["see a/src/main.rs", "the diff --git a/src/main.rs"] {
            let readings = cut(&text.chars().collect::<Vec<_>>());
            assert!(readings.repo_root.is_empty(), "{text}");
            assert_eq!(shown(text), ["a/src/main.rs"], "{text}");
        }

        let Some(root) = repository("onebucket", &["src/main.rs", "a/src/main.rs"]) else {
            return;
        };
        let mut seen = Seen::blocking();
        let spans = spans(
            &[line("--- a/src/main.rs")],
            std::slice::from_ref(&root),
            Some(&root),
            None,
            &mut seen,
        );
        assert_eq!(spans.len(), 1, "one link, not one per bucket");
        assert_eq!(spans[0].path, root.join("src/main.rs"));
        assert_eq!(spans[0].parts, [(0, 6, 11)]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What a line's readings guess, as written.
    fn guessed(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        cut(&chars)
            .guesses
            .iter()
            .map(|&(s, e)| chars[s..e].iter().collect())
            .collect()
    }

    /// S7: CJK prose glued to a path (Orca's `trimGluedNonAsciiProse` and
    /// `trimLeadingGluedCjkProse`): prose above U+007F at the end is cut
    /// when a letter or a digit precedes the cut, and a run of CJK prose at
    /// the start is cut when a letter, a digit, a dot or an underscore
    /// follows. The reading as written stays; the guess is narrower.
    #[test]
    fn cjk_prose_glued_to_a_path_is_cut_into_a_guess() {
        assert_eq!(shown("见src/a.rs"), ["见src/a.rs"]);
        assert_eq!(guessed("见src/a.rs"), ["src/a.rs"]);
        assert_eq!(guessed("src/a.rs见"), ["src/a.rs"]);
        assert_eq!(guessed("src/a.rs见，更多"), ["src/a.rs"]);
        assert_eq!(guessed("のsrc/a.rs"), ["src/a.rs"]);
        assert_eq!(guessed("\u{D55C}src/a.rs"), ["src/a.rs"]);
        assert_eq!(guessed("src/ab.rs了，更多"), ["src/ab.rs"]);
        // Prose on both sides: one guess per side.
        assert_eq!(guessed("见src/a.rs了"), ["见src/a.rs", "src/a.rs了"]);
        // Nothing that starts a path follows the leading prose; nothing
        // but a letter or a digit precedes the trailing cut.
        assert_eq!(guessed("见/src/a.rs"), Vec::<String>::new());
        assert_eq!(guessed("src/a.rs-见"), Vec::<String>::new());
        // The CJK characters the path's body already keeps are no prose.
        assert_eq!(shown("src/a\u{30FB}b.rs"), ["src/a\u{30FB}b.rs"]);
        assert_eq!(guessed("src/a\u{30FB}b.rs"), Vec::<String>::new());
        assert_eq!(shown("error at src/a.rs now"), ["src/a.rs"]);
        assert!(guessed("error at src/a.rs now").is_empty());
    }

    /// S7: a guess is a link only when the disk says so: a path glued to
    /// CJK prose links as its guess, on the guess's cells, while the reading
    /// as written (with the prose) names nothing.
    #[test]
    fn a_path_glued_to_cjk_prose_links_as_its_guess() {
        let dir = folder("cjk", &["src/a.rs"]);
        let mut seen = Seen::blocking();
        let spans = spans(
            &[line("见src/a.rs")],
            std::slice::from_ref(&dir),
            None,
            None,
            &mut seen,
        );
        assert_eq!(spans.len(), 1, "one link, not one per reading");
        assert_eq!(spans[0].path, dir.join("src/a.rs"));
        assert_eq!(spans[0].parts, [(0, 1, 8)], "the guess's cells alone");
        assert!(
            linked("src/missing.rs见", &dir).is_empty(),
            "a guess that is not on disk is no link"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S7: `@scope/pkg`, `@src/a.ts` (Orca's `readScopedPackageRange`): a
    /// guess from the `@`, after whitespace, an opener, a quote or the row's
    /// start, and not when a dot follows the `@`. A link only when a folder
    /// so named exists; the `@` is on the link's cells.
    /// S11: a match inside a URL scheme is no path, so no drive is read
    /// in it either (`https://x/y` holds no drive `s:`).
    #[test]
    fn a_drive_glued_inside_a_url_scheme_is_no_guess() {
        assert_eq!(guessed("https://x/y"), Vec::<String>::new());
    }

    #[test]
    fn a_scope_or_relative_path_after_an_at_sign_is_a_guess() {
        for (text, scope) in [
            ("@src/a.ts", "@src/a.ts"),
            ("see @scope/pkg", "@scope/pkg"),
            ("(@src/a.ts)", "@src/a.ts"),
            ("{@scope/pkg}", "@scope/pkg"),
            ("'@src/a.ts'", "@src/a.ts"),
        ] {
            assert_eq!(guessed(text), [scope], "{text}");
        }
        assert_eq!(shown("@src/a.ts"), ["src/a.ts"]);
        for text in ["a@src/a.ts", "x_@src/a.ts", "@./x.rs"] {
            assert!(guessed(text).is_empty(), "{text}");
        }

        let dir = folder("scoped", &["@src/a.ts", "@scope/pkg"]);
        assert_eq!(linked("@src/a.ts", &dir), [dir.join("@src/a.ts")]);
        assert_eq!(linked("see (@scope/pkg)", &dir), [dir.join("@scope/pkg")]);
        assert!(linked("@src/missing.ts", &dir).is_empty());
        let mut seen = Seen::blocking();
        let spans = spans(
            &[line("see @src/a.ts")],
            std::slice::from_ref(&dir),
            None,
            None,
            &mut seen,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].parts, [(0, 4, 9)], "from the `@`");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S7: a drive glued to a word (`-IC:\x`, `fooC:\y`; Orca's
    /// `readWordGluedDriveRange`): a guess from the character before the
    /// drive letter, which is no reading as written, and no lower than the
    /// second column (Orca's `max(1, previousMatchEnd)`). Such text names a
    /// Windows path: only the range is read here.
    #[test]
    fn a_drive_glued_to_a_word_is_read_as_a_guess() {
        assert_eq!(shown("cl -IC:\\x now"), Vec::<String>::new());
        assert_eq!(
            guessed("cl -IC:\\x now"),
            ["-IC:\\x"],
            "from the word character"
        );
        assert!(guessed("-IC:\\x").is_empty(), "no lower than column 1");
        assert_eq!(guessed("fooC:\\y"), ["ooC:\\y"]);
        assert_eq!(shown("a/b.rs fooC:\\y"), ["a/b.rs"]);
        assert_eq!(guessed("a/b.rs fooC:\\y"), ["ooC:\\y"]);
        assert!(guessed("C:\\y").is_empty(), "a drive on its own is a path");
        assert_eq!(shown("C:\\y"), ["C:\\y"]);
    }

    /// S8: a path with spaces grows forward over the following single-spaced
    /// words (Orca's `growSpacedPathRanges`): `docs/My` is no filename, so
    /// `Files/a.txt` is taken. A relative path whose own word is already a
    /// filename takes nothing: `My Files/a.txt` alone yields no guess (the
    /// quotes mark such a start, see below), and no word is ever taken
    /// backwards.
    #[test]
    fn a_path_with_spaces_grows_over_the_following_words() {
        assert_eq!(
            shown("see docs/My Files/a.txt now"),
            ["docs/My", "Files/a.txt"]
        );
        assert_eq!(
            guessed("see docs/My Files/a.txt now"),
            ["docs/My Files/a.txt"]
        );
        assert_eq!(shown("My Files/a.txt now"), ["Files/a.txt"]);
        assert_eq!(
            guessed("My Files/a.txt now"),
            Vec::<String>::new(),
            "a relative path whose own word is a filename does not grow"
        );
        assert_eq!(guessed("My Files/a.txt"), Vec::<String>::new());
        // The word taken is the whole word (`Files/a.txt`): the growth makes one
        // guess per word.
        // A relative path that is no filename yet takes words to its first
        // filename word; a rooted path takes them to Orca's ten words.
        assert_eq!(
            guessed("see docs/My and more words"),
            ["docs/My and", "docs/My and more", "docs/My and more words"]
        );
        assert_eq!(
            guessed("/a/My and more words"),
            ["/a/My and", "/a/My and more", "/a/My and more words"]
        );
        let long = format!(
            "/a/My{}",
            (1..12).map(|n| format!(" w{n}")).collect::<String>()
        );
        assert_eq!(
            guessed(&long).len(),
            9,
            "ten words in all, the path's own included"
        );
        // The growth stops at a rooted start.
        assert_eq!(
            guessed("docs/My Files/a.txt /other/x.rs"),
            ["docs/My Files/a.txt"]
        );
        assert_eq!(
            guessed("/a/My Files/x.rs /other/y.rs"),
            ["/a/My Files/x.rs"]
        );
        // What only trails a taken word is left off, and what trails the
        // reading inside its own word beyond a dot grows nothing.
        assert_eq!(
            guessed("see (docs/My Files/a.txt), now"),
            ["docs/My Files/a.txt"]
        );
        assert_eq!(guessed("see (docs/My) and more"), Vec::<String>::new());
    }

    /// S8: a spaced guess is a link only when the disk says so, on the cells
    /// of its words; a line with no separator names nothing however many
    /// words it has.
    #[test]
    fn a_path_with_spaces_links_when_it_exists() {
        let dir = folder("spaced", &["docs/My Files/a.txt", "notes.md"]);
        let mut seen = Seen::blocking();
        let first = spans(
            &[line("see docs/My Files/a.txt now")],
            std::slice::from_ref(&dir),
            None,
            None,
            &mut seen,
        );
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].path, dir.join("docs/My Files/a.txt"));
        assert_eq!(first[0].parts, [(0, 4, 19)], "the three words' cells");
        assert_eq!(first[0].line, None);
        for text in ["no such file here", "My Files/a.txt", "docs/My Files/b.txt"] {
            assert!(linked(text, &dir).is_empty(), "{text}");
        }
        assert_eq!(
            linked("see notes.md and more words", &dir),
            [dir.join("notes.md")]
        );
        let mut seen = Seen::blocking();
        let found = spans(
            &[line("docs/My Files/a.txt:12 and more")],
            std::slice::from_ref(&dir),
            None,
            None,
            &mut seen,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].path.clone(), found[0].line, found[0].parts.clone()),
            (dir.join("docs/My Files/a.txt"), Some(12), vec![(0, 0, 22)])
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S8: a rooted path with spaces links from the root and from `~`: the
    /// following words are taken up to Orca's ten words, and the disk says
    /// where the path ends.
    #[test]
    fn a_rooted_path_with_spaces_links() {
        let dir = folder("spaced-root", &["My Files/a.txt"]);
        let home = folder("spaced-home", &["My Files/a.txt"]);
        let path = dir.join("My Files/a.txt");
        let text = format!("at {} and more", path.display());
        let mut seen = Seen::blocking();
        let found = spans(
            &[line(&text)],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
            None,
            None,
            &mut seen,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, path);
        assert_eq!(
            found[0].parts,
            [(0, 3, path.display().to_string().chars().count())]
        );
        let mut seen = Seen::blocking();
        let first = spans(
            &[line("see ~/My Files/a.txt now")],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
            None,
            Some(&home),
            &mut seen,
        );
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].path, home.join("My Files/a.txt"));
        assert_eq!(first[0].parts, [(0, 4, 16)]);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S8: a quoted spaced path (Orca's `detectQuotedSpacedPathRanges`): the
    /// quotes mark where a spaced path starts, which growth alone cannot see.
    /// A guess is the quoted text, with an optional prefix of up to two of
    /// `b`, `B`, `r`, `R`, `u`, `U`, `f`, `F` before the quote, after no
    /// letter, digit, underscore or separator; it holds whitespace but no
    /// `://`, and a separator or a filename.
    #[test]
    fn a_quoted_path_with_spaces_is_a_guess() {
        for (text, quoted) in [
            ("\"My Files/a.txt\"", "My Files/a.txt"),
            ("'My Files/a.txt'", "My Files/a.txt"),
            ("f\"My Files/a.txt\"", "My Files/a.txt"),
            ("br'My Files/a.txt'", "My Files/a.txt"),
            ("see \"My Files/a.txt\"", "My Files/a.txt"),
            ("\"My Folder/a.txt\"", "My Folder/a.txt"),
            ("\"my notes.txt\"", "my notes.txt"),
            ("\"/My Files/a.txt\"", "/My Files/a.txt"),
        ] {
            assert_eq!(guessed(text), [quoted], "{text}");
        }
        for text in [
            "'My Folder'",
            "\"just words\"",
            "\"a b://c\"",
            "x\"My Files/a.txt\"",
            "_'My Files/a.txt'",
            "/\"My Files/a.txt\"",
            "\"My Files\"",
        ] {
            assert_eq!(guessed(text), Vec::<String>::new(), "{text}");
        }
    }

    /// S8: a quoted spaced path links on the quoted text's cells, without
    /// the quotes and a prefix; a quoted text that names nothing is no link.
    #[test]
    fn a_quoted_path_with_spaces_links_without_the_quotes() {
        let dir = folder("quoted", &["My Files/a.txt", "My Folder/a.txt"]);
        for (text, from) in [("see \"My Files/a.txt\"", 5), ("f\"My Files/a.txt\"", 2)] {
            let mut seen = Seen::blocking();
            let found = spans(
                &[line(text)],
                std::slice::from_ref(&dir),
                None,
                None,
                &mut seen,
            );
            assert_eq!(found.len(), 1, "{text}");
            assert_eq!(found[0].path, dir.join("My Files/a.txt"));
            assert_eq!(
                found[0].parts,
                [(0, from, 14)],
                "the quoted text's cells, {text}"
            );
        }
        assert_eq!(
            linked("\"My Folder/a.txt\"", &dir),
            [dir.join("My Folder/a.txt")]
        );
        assert!(linked("\"just words\"", &dir).is_empty());
        assert!(linked("\"My Files/b.txt\"", &dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S8: a quoted path that exists is one link on its whole range: the
    /// readings inside it (`docs/My`, a folder that exists too) yield to it,
    /// as the first of them would open on a click. They are links again when
    /// the quoted path names nothing.
    #[test]
    fn a_resolved_quoted_path_is_one_link_over_the_readings_inside_it() {
        let dir = folder("quoted-whole", &["docs/My/", "docs/My Folder/a.txt"]);
        let paths = |text: &str| {
            found(text, &dir)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths("\"docs/My Folder/a.txt\""),
            [dir.join("docs/My Folder/a.txt")],
            "the quoted path alone"
        );
        assert_eq!(
            found("\"docs/My Folder/a.txt\"", &dir)[0].parts,
            [(0, 1, 20)],
            "on the quoted text's cells"
        );
        assert_eq!(
            paths("\"docs/My Folder/b.txt\""),
            [dir.join("docs/My")],
            "the shorter hit is the fallback"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The links of one line in `cwd`, whole: their lines and their cells.
    fn found(text: &str, cwd: &PathBuf) -> Vec<LinkSpan> {
        let mut seen = Seen::blocking();
        spans(
            &[line(text)],
            std::slice::from_ref(cwd),
            None,
            None,
            &mut seen,
        )
        .to_vec()
    }

    /// S9: an enclosed line and column after a path (MSBuild, TSLint,
    /// kotlinc): `(l, c)`, `(l,c)`, `[l, c]`, `[l,c]:` and `(l)`. The path
    /// is probed without the suffix, the column is dropped, and the suffix's
    /// cells are the link's.
    #[test]
    fn an_enclosed_line_and_column_after_a_path_is_its_line() {
        let dir = folder("enclosed", &["src/a.rs", "notes.md"]);
        for (text, path, line, cells) in [
            ("see src/a.rs(12, 5)", "src/a.rs", 12, (4, 15)),
            ("src/a.rs(12,5)", "src/a.rs", 12, (0, 14)),
            ("src/a.rs[12, 5]", "src/a.rs", 12, (0, 15)),
            ("src/a.rs[12,5]: x", "src/a.rs", 12, (0, 15)),
            ("src/a.rs(12)", "src/a.rs", 12, (0, 12)),
            ("at notes.md(3, 4) now", "notes.md", 3, (3, 14)),
        ] {
            let spans = found(text, &dir);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!(spans[0].path, dir.join(path), "{text}");
            assert_eq!(spans[0].line, Some(line), "{text}");
            assert_eq!(spans[0].parts, [(0, cells.0, cells.1)], "{text}");
        }
        for text in ["see src/missing.rs(12, 5)", "see src/missing.rs[12, 5]:"] {
            assert!(found(text, &dir).is_empty(), "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S9: the line before the path (httpd, gfortran, Octave, BibTeX):
    /// `Syntax error on line N of path`, `At line N of file path`, `near
    /// line N of file path`, `-- line N of file path`, and `near line N,
    /// column M in file path` (the column dropped).
    #[test]
    fn a_line_printed_before_the_path_is_its_line() {
        let dir = folder("before", &["src/a.rs"]);
        for (head, line) in [
            ("Syntax error on line 12 of ", 12),
            ("At line 12 of file ", 12),
            ("near line 12 of file ", 12),
            ("-- line 12 of file ", 12),
            ("near line 12, column 5 in file ", 12),
        ] {
            let text = format!("{head}src/a.rs");
            let spans = found(&text, &dir);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!(spans[0].path, dir.join("src/a.rs"), "{text}");
            assert_eq!(spans[0].line, Some(line), "{text}");
            assert_eq!(spans[0].parts, [(0, head.chars().count(), 8)]);
        }
        assert!(
            found("At line 12 of file src/missing.rs", &dir).is_empty(),
            "the path must exist"
        );
        assert_eq!(
            found("on line 12 of src/a.rs", &dir)[0].line,
            None,
            "a line a listed tool did not print"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S9: rustdoc's doc tests (`path - Item::name (line N)`, `path -
    /// (line N)`) and Babel, JSHint, PHP and MATLAB (`path: line N, col M`,
    /// `path on line N`, `path: Line: N Column: M`): the suffix is read
    /// after the path and its cells are the link's.
    #[test]
    fn a_rustdoc_or_babel_line_after_a_path_is_its_line() {
        let dir = folder("rustdoc", &["src/lib.rs", "src/a.js", "index.php", "a.m"]);
        for (text, path, line, from) in [
            ("src/lib.rs - (line 12)", "src/lib.rs", 12, 0),
            (
                "src/lib.rs - some::Item::name (line 12)",
                "src/lib.rs",
                12,
                0,
            ),
            ("src/a.js: line 3, col 5", "src/a.js", 3, 0),
            ("error in src/a.js on line 3", "src/a.js", 3, 9),
            ("index.php on line 3", "index.php", 3, 0),
            ("src/a.js: Line: 3 Column: 5", "src/a.js", 3, 0),
            ("File: a.m Line: 3 Column: 5", "a.m", 3, 6),
        ] {
            let spans = found(text, &dir);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!(spans[0].path, dir.join(path), "{text}");
            assert_eq!(spans[0].line, Some(line), "{text}");
            assert_eq!(
                spans[0].parts,
                [(0, from, text.chars().count() - from)],
                "the whole text, {text}"
            );
        }
        assert!(
            found("src/missing.js: line 3, col 5", &dir).is_empty(),
            "the path must exist"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S9: the suffix after a reading is read alone, with no disk: the
    /// column is dropped, the digits end at a word's end, and what is not
    /// one of these forms is no suffix.
    #[test]
    fn a_line_suffix_is_read_after_the_reading_alone() {
        let read = |text: &str, path: &str| {
            let chars: Vec<char> = text.chars().collect();
            suffix(&chars, 0, path.chars().count())
        };
        let suffix = read("src/a.rs: line 3, col 5", "src/a.rs").unwrap();
        assert_eq!((suffix.cut, suffix.len, suffix.line), (0, 15, 3));
        assert_eq!(read("src/a.rs(12, 5)", "src/a.rs(12").unwrap().len, 7);
        for text in [
            "src/a.rs: line 3x",
            "src/a.rs (29 lines)",
            "src/a.rs:12",
            "src/a.rs - (line 0)",
            "src/a.rs (12, 5)",
        ] {
            let path = text.split([':', ' ', '-']).next().unwrap();
            assert!(read(text, path).is_none(), "{text:?} {path:?}");
        }
    }

    /// S10: a Markdown link `[label](destination)` is read from its
    /// destination alone: the label and the brackets are no reading, as
    /// Orca blanks them before its other detectors (`remainingText`). A
    /// relative destination resolves in the folders, a line suffix keeps
    /// its line, and a destination with a web scheme is no reading.
    #[test]
    fn a_markdown_link_reads_its_destination_alone() {
        assert_eq!(shown("[a](src/a.rs)"), ["src/a.rs"]);
        assert_eq!(
            shown("[src/b.rs](src/a.rs)"),
            ["src/a.rs"],
            "the label is not read"
        );
        assert_eq!(shown("see [guide](docs/guide.md) now"), ["docs/guide.md"]);
        assert_eq!(shown("[a](<docs/guide.md>)"), ["docs/guide.md"]);
        assert_eq!(
            shown("[a](docs/guide.md \"the guide\")"),
            ["docs/guide.md"],
            "a title is no part of the destination"
        );
        assert_eq!(shown("[a](notes.md)"), ["notes.md"]);
        assert_eq!(
            shown("[a](https://x/y.rs) and [b](mailto:a@b.c)"),
            Vec::<String>::new(),
            "a web destination is no reading"
        );
        assert_eq!(
            shown("[a](docs/guide.md"),
            ["docs/guide.md"],
            "an unclosed link is no link: its words are read as any other"
        );
        assert_eq!(shown("[a](src/a.rs) and more words"), ["src/a.rs"]);
        assert_eq!(
            guessed("[a](src/a.rs) and more words"),
            Vec::<String>::new()
        );

        let dir = folder("markdown", &["src/a.rs", "docs/guide.md", "notes.md"]);
        for (text, path, line, cells) in [
            ("[a](src/a.rs)", "src/a.rs", None, (4, 8)),
            ("[a](src/a.rs:12)", "src/a.rs", Some(12), (4, 11)),
            ("[a](<docs/guide.md>)", "docs/guide.md", None, (5, 13)),
            (
                "[a](docs/guide.md \"the guide\")",
                "docs/guide.md",
                None,
                (4, 13),
            ),
            ("[notes.md](notes.md)", "notes.md", None, (11, 8)),
            (
                "[a](src/missing.rs) [b](notes.md)",
                "notes.md",
                None,
                (24, 8),
            ),
        ] {
            let spans = found(text, &dir);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!(
                (spans[0].path.clone(), spans[0].line),
                (dir.join(path), line)
            );
            assert_eq!(
                spans[0].parts,
                [(0, cells.0, cells.1)],
                "the destination's cells, {text}"
            );
            assert_eq!(
                spans[0].target(),
                Target::Viewer {
                    path: dir.join(path),
                    line
                },
                "{text}"
            );
        }
        assert!(
            found("[a](src/a.rs) [b](docs/guide.md)", &dir)
                .iter()
                .map(|span| span.path.clone())
                .eq([dir.join("src/a.rs"), dir.join("docs/guide.md")]),
            "two links, in order"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S10: a `file://` URI is a link to the path it names, percent-decoded,
    /// with its `#L` fragment as the line, on the URI's cells: the same
    /// targets as a path (a folder reveals, a file opens in the viewer).
    /// Orca's terminal pass rejects a host other than the local one
    /// (`terminal-file-url-target.ts:52-66`), so `file://host/share/x` is
    /// no link here either.
    #[test]
    fn a_file_uri_links_its_decoded_path_with_its_line() {
        let dir = folder("fileuri", &["src/a.rs", "a b.txt", "notes/"]);
        // A file URI writes its path with forward slashes, and at least one
        // slash follows `file:` (Orca's `FILE_URI_TOKEN`; Java's
        // `File.toURI()` prints `file:/C:/a.html`): the path's own `C:\…`
        // after `file://` would read as a host, and after `file:` no URI.
        let full = dir
            .display()
            .to_string()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        let uri = |tail: &str| format!("file:///{full}/{tail}");
        // The same form on every system: three slashes, the path behind.
        assert!(
            uri("src/a.rs").starts_with("file:///"),
            "{}",
            uri("src/a.rs")
        );
        // A Windows drive path behind the empty authority, read on any system.
        assert_eq!(
            file_uri("file:///C:/Users/me/a%20b.rs#L3"),
            Some((PathBuf::from("C:/Users/me/a b.rs"), Some(3)))
        );
        // … and behind one slash, the form Java prints for a drive path.
        assert_eq!(
            file_uri("file:/C:/Users/me/x.rs#L2"),
            Some((PathBuf::from("C:/Users/me/x.rs"), Some(2)))
        );
        // The detector reads that form too, on any system: one slash is enough.
        let text = "see file:/C:/Users/me/x.rs";
        let chars: Vec<char> = text.chars().collect();
        let readings = cut(&chars);
        let read: Vec<String> = readings
            .paths
            .iter()
            .map(|&(a, b)| chars[a..b].iter().collect())
            .collect();
        assert_eq!(read, ["file:/C:/Users/me/x.rs"]);
        assert_eq!(
            shown(&format!("see {} now", uri("src/a.rs"))),
            [uri("src/a.rs")]
        );
        assert_eq!(
            shown(&format!("({})", uri("src/a.rs"))),
            [uri("src/a.rs")],
            "a closer that nothing opened is left off"
        );
        assert_eq!(shown("at file://host/share/x"), Vec::<String>::new());
        assert_eq!(shown("file:///"), Vec::<String>::new());
        let file = dir.join("src/a.rs");
        let spaces = format!("see {}", uri("a%20b.txt"));
        for (text, path, line, is_dir, cells) in [
            (uri("src/a.rs"), file.clone(), None, false, (0, None)),
            (
                format!("see {}#L12", uri("src/a.rs")),
                file.clone(),
                Some(12),
                false,
                (4, None),
            ),
            (
                uri("src/a.rs#L12-L30"),
                file.clone(),
                Some(12),
                false,
                (0, None),
            ),
            (
                uri("src/a.rs#l12c5"),
                file.clone(),
                Some(12),
                false,
                (0, None),
            ),
            (spaces.clone(), dir.join("a b.txt"), None, false, (4, None)),
            (
                format!("({})", uri("src/a.rs")),
                file.clone(),
                None,
                false,
                (1, Some(1)),
            ),
            (uri("notes/"), dir.join("notes"), None, true, (0, None)),
            (
                // One slash (`file:/C:/…`, `file:/Users/…`), as Java prints it.
                format!("file:/{full}/src/a.rs"),
                file.clone(),
                None,
                false,
                (0, None),
            ),
        ] {
            let spans = found(&text, &dir);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!((spans[0].path.clone(), spans[0].line), (path.clone(), line));
            let count = text.chars().count() - cells.0 - cells.1.unwrap_or(0);
            assert_eq!(spans[0].parts, [(0, cells.0, count)], "the URI's cells");
            assert_eq!(
                spans[0].target(),
                if is_dir {
                    Target::Reveal(path)
                } else {
                    Target::Viewer { path, line }
                },
                "{text}"
            );
        }
        assert_eq!(
            shown(&spaces),
            [uri("a%20b.txt")],
            "the cells hold the URI as written"
        );
        assert!(
            found(&uri("src/missing.rs#L12"), &dir).is_empty(),
            "the path must exist"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S10: a `#L12` fragment at a path's end is its line (a range opens at
    /// its first line), and the fragment's cells are the link's, as the
    /// `:42` suffix's are (Orca's `TERMINAL_LINE_HASH_FRAGMENT`). A fragment
    /// glued to a word (`#L12n-guide`) is taken whole or not at all: it ends
    /// at the `#`, as before.
    #[test]
    fn a_line_hash_fragment_on_a_path_is_its_line() {
        assert_eq!(shown("src/a.rs#L12"), ["src/a.rs#L12"]);
        assert_eq!(shown("see src/a.rs#L12-L30 now"), ["src/a.rs#L12-L30"]);
        assert_eq!(shown("src/a.rs#L12c5: x"), ["src/a.rs#L12c5"]);
        assert_eq!(
            shown("src/a.rs#L12n-guide"),
            ["src/a.rs"],
            "a fragment glued to a word is no fragment"
        );
        assert_eq!(shown("src/a.rs#section"), ["src/a.rs"]);
        let dir = folder("hash", &["src/a.rs"]);
        for text in ["src/a.rs#L12", "src/a.rs#L12-L30", "src/a.rs#l12c5"] {
            let spans = found(text, &dir);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!(
                (spans[0].path.clone(), spans[0].line),
                (dir.join("src/a.rs"), Some(12))
            );
            assert_eq!(
                spans[0].parts,
                [(0, 0, text.chars().count())],
                "the fragment's cells are the link's, {text}"
            );
        }
        assert_eq!(found("see src/a.rs#L12 now", &dir)[0].parts, [(0, 4, 12)]);
        assert!(found("src/missing.rs#L12", &dir).is_empty());
        assert!(found("src/a.rs#L0", &dir).is_empty(), "line 0 is no line");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S10: Windows roots on any host, as Orca's Windows-host regex reads
    /// them (`terminal-links.ts:53-60`): a UNC root `\\host\share\`, whose
    /// host or share may end in `$` (`\\wsl$\Ubuntu`), and a URL-style
    /// drive `/E:/`. Only the range is read here: the disk of this host
    /// says the rest. Elsewhere `$` stays shell text.
    #[test]
    fn unc_and_rooted_drive_roots_are_read_on_any_host() {
        for path in [
            "\\\\host$\\share\\a.txt",
            "\\\\host\\share\\a.txt",
            "\\\\wsl$\\Ubuntu\\home\\u\\a.txt",
            "//host/share/x.rs",
            "/E:/x/y.rs",
        ] {
            assert_eq!(shown(&format!("at {path} now")), [path], "{path}");
        }
        assert_eq!(shown("see \\\\host\\C$\\x now"), ["\\\\host\\C", "\\x"]);
    }

    /// S10: the four CJK path characters of Orca's body
    /// (`terminal-links.ts:52`) are path characters: a path holding one is
    /// one reading, and no guess is made around it.
    #[test]
    fn a_path_with_a_cjk_path_character_is_one_reading() {
        for c in ['\u{30FB}', '\u{FF65}', '\u{301C}', '\u{FF5E}'] {
            let path = format!("src/a{c}b.rs");
            assert_eq!(shown(&format!("see {path} now")), [path.as_str()], "{path}");
            assert_eq!(
                guessed(&format!("see {path} now")),
                Vec::<String>::new(),
                "{path}"
            );
        }
    }

    /// S3 (L10): a bare name without a dot is a reading only when it is a
    /// known one (Orca's list, and this repository's `docs`, `crates` and
    /// `scripts`), exactly, and a link only when it exists on disk. A line
    /// suffix is its line.
    #[test]
    fn a_known_bare_name_is_a_link_when_it_exists() {
        let known = [
            "Makefile",
            "makefile",
            "GNUmakefile",
            "Dockerfile",
            "Containerfile",
            "justfile",
            "Justfile",
            "Rakefile",
            "Gemfile",
            "Procfile",
            "LICENSE",
            "README",
            "CHANGELOG",
            "AUTHORS",
            "NOTICE",
            "CONTRIBUTING",
            "docs",
            "crates",
            "scripts",
        ];
        for name in known {
            assert_eq!(shown(name), [name], "{name}");
        }
        assert_eq!(shown("run Makefile:12 now"), ["Makefile:12"]);
        for text in ["Readme", "a", "src", "xMakefile"] {
            assert_eq!(shown(text), Vec::<String>::new(), "{text}");
        }
        let dir = folder("known", &["Makefile", "docs/", "src/"]);
        let spans = found("Makefile", &dir);
        assert_eq!(spans.len(), 1);
        assert_eq!(
            (spans[0].path.clone(), spans[0].line, spans[0].parts.clone()),
            (dir.join("Makefile"), None, vec![(0, 0, 8)])
        );
        assert_eq!(
            found("see docs now", &dir)[0].target(),
            Target::Reveal(dir.join("docs"))
        );
        let spans = found("run Makefile:12 now", &dir);
        assert_eq!(
            (spans[0].path.clone(), spans[0].line, spans[0].parts.clone()),
            (dir.join("Makefile"), Some(12), vec![(0, 4, 11)])
        );
        assert!(found("Dockerfile", &dir).is_empty(), "it must exist");
        assert!(found("crates", &dir).is_empty(), "it must exist");
        assert!(
            found("src", &dir).is_empty(),
            "a name that is not known is no reading, though it exists"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S11 (orca-hyperlinks T8; Orca's `terminal-path-exists-cache.ts`):
    /// the disk's answers on an injected clock. A hit stands for `HIT_TTL`
    /// (PR #1310, round 4: a file gone since the scan stops being a link)
    /// and a miss for `MISS_TTL`, each asked again once its time is up, and
    /// not before: a file made after a miss is a link at the first scan
    /// after it. A new folder set clears the answers.
    #[test]
    fn a_hit_and_a_miss_are_asked_again_after_their_ttls() {
        let dir = folder("ttl", &["a.txt"]);
        let start = Instant::now();
        let after = |secs: u64| start + Duration::from_secs(secs);
        let mut links = Links::in_folder(Some(dir.clone()));
        let paths = |links: &mut Links, now: Instant| {
            links
                .scan(&[line("a.txt b.txt")], now)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&mut links, start), [dir.join("a.txt")]);
        std::fs::write(dir.join("b.txt"), b"x").unwrap();
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        assert_eq!(
            paths(&mut links, after(9)),
            [dir.join("a.txt")],
            "before the TTL a miss stands"
        );
        assert_eq!(
            paths(&mut links, after(10)),
            [dir.join("a.txt"), dir.join("b.txt")],
            "the miss is asked again; the hit stands past a miss's TTL"
        );
        assert_eq!(
            paths(&mut links, after(59)),
            [dir.join("a.txt"), dir.join("b.txt")],
            "before its TTL a hit stands, though its file is gone"
        );
        assert_eq!(
            paths(&mut links, after(60)),
            [dir.join("b.txt")],
            "the hit is asked again once its TTL is up, and is no link"
        );
        let other = folder("ttl-other", &[]);
        links.folders = vec![other.clone()];
        assert!(paths(&mut links, after(11)).is_empty());
        links.folders = vec![dir.clone()];
        assert_eq!(
            paths(&mut links, after(12)),
            [dir.join("b.txt")],
            "a new folder set clears the answers"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S11: at most `MAX_SEEN` answers are kept, as Orca's LRU keeps them:
    /// a read touches an answer like a write, and the least recently
    /// touched is evicted first.
    #[test]
    fn the_cap_evicts_the_least_recently_touched_answer() {
        let dir = folder("cap", &["a.txt"]);
        let start = Instant::now();
        let mut links = Links::in_folder(Some(dir.clone()));
        let paths = |links: &mut Links, text: &str| {
            links
                .scan(&[line(text)], start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&mut links, "a.txt"), [dir.join("a.txt")]);
        // The cap less one other candidates, all missing: the cache is full.
        let others: Vec<String> = (0..MAX_SEEN - 1).map(|n| format!("m{n}.txt")).collect();
        assert!(paths(&mut links, &others.join(" ")).is_empty());
        // A read of the hit touches it: the one answer over the cap evicts
        // another.
        assert_eq!(paths(&mut links, "a.txt"), [dir.join("a.txt")]);
        assert!(paths(&mut links, "last.txt").is_empty());
        std::fs::write(dir.join("m0.txt"), b"x").unwrap();
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        assert_eq!(
            paths(&mut links, "a.txt m0.txt"),
            [dir.join("a.txt"), dir.join("m0.txt")],
            "the hit read last stays, though its file is gone; the first one in is asked again"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S11 (Orca's `terminal-path-existence-batch.ts`): a pane's frame asks
    /// the disk off the UI thread. Two lines naming the same missing
    /// candidate ask once, a candidate with an answer is not asked, and
    /// nothing is asked again while it is in flight or its miss stands; the
    /// answers of the batch are the links of the next frame. A batch asked
    /// under other folders than the pane's names other paths: dropped.
    #[test]
    fn a_frame_asks_its_missing_candidates_in_one_batch() {
        let dir = folder("batch", &["a.txt"]);
        let start = Instant::now();
        let mut links = Links {
            folders: vec![dir.clone()],
            ..Default::default()
        };
        let paths = |links: &mut Links, now: Instant| {
            links
                .scan(&[line("a.txt b.txt"), line("see b.txt and c.txt")], now)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        assert!(
            paths(&mut links, start).is_empty(),
            "nothing is a link before the disk answered"
        );
        let batch = links.batch();
        assert_eq!(
            batch.keys,
            ["a.txt", "b.txt", "c.txt"],
            "each missing candidate once"
        );
        assert!(links.batch().is_empty(), "one batch per scan");
        assert!(paths(&mut links, start).is_empty(), "still no link");
        assert!(
            links.batch().is_empty(),
            "a candidate still in flight is not asked twice"
        );
        let answers = ask(batch, vec![dir.clone()], None);
        assert_eq!(
            answers.answers,
            [
                (
                    "a.txt".to_string(),
                    Some((
                        dir.join("a.txt"),
                        None,
                        false,
                        opens(
                            &std::fs::metadata(dir.join("a.txt")).unwrap(),
                            &dir.join("a.txt")
                        ),
                    )),
                ),
                ("b.txt".to_string(), None),
                ("c.txt".to_string(), None)
            ]
        );
        links.store(answers, std::slice::from_ref(&dir), start);
        assert_eq!(
            paths(&mut links, start),
            [dir.join("a.txt")],
            "the answers of the batch are the next frame's links"
        );
        assert!(links.batch().is_empty(), "a miss stands for the TTL");
        std::fs::write(dir.join("c.txt"), b"x").unwrap();
        // A batch asked under other folders than the pane's names other
        // paths: dropped, so it makes no link here.
        let other = folder("batch-other", &["b.txt"]);
        let stale = ask(
            Batch {
                keys: vec!["b.txt".to_string()],
                visit: 0,
            },
            vec![other.clone()],
            None,
        );
        assert_eq!(
            stale.answers,
            [(
                "b.txt".to_string(),
                Some((
                    other.join("b.txt"),
                    None,
                    false,
                    opens(
                        &std::fs::metadata(other.join("b.txt")).unwrap(),
                        &other.join("b.txt")
                    )
                ))
            )]
        );
        links.store(stale, std::slice::from_ref(&other), start);
        assert_eq!(
            paths(&mut links, start + MISS_TTL),
            [dir.join("a.txt")],
            "a batch asked under other folders is dropped"
        );
        let batch = links.batch();
        assert_eq!(
            batch.keys,
            ["b.txt", "c.txt"],
            "a miss that is up is asked again; a candidate with an answer is not"
        );
        let answers = ask(batch, vec![dir.clone()], None);
        links.store(answers, std::slice::from_ref(&dir), start + MISS_TTL);
        assert_eq!(
            paths(&mut links, start + MISS_TTL),
            [dir.join("a.txt"), dir.join("c.txt")],
            "the file made after the miss is a link"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S2: a miss is asked again once its TTL is up though the rows and the
    /// folders stay the same: the frame after the earliest standing miss's
    /// expiry reads the rows again; before it, the last frame's links stand.
    #[test]
    fn a_miss_that_is_up_rescans_though_the_rows_and_folders_stay_the_same() {
        let dir = folder("rescan", &[]);
        let start = Instant::now();
        let mut links = Links {
            folders: vec![dir.clone()],
            ..Default::default()
        };
        let key = 7;
        assert!(
            links
                .scan(&[line("a.txt")], start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
                .is_empty()
        );
        let answers = ask(links.batch(), vec![dir.clone()], None);
        assert_eq!(answers.answers, [("a.txt".to_string(), None)]);
        links.store(answers, std::slice::from_ref(&dir), start);
        assert!(
            links
                .scan(&[line("a.txt")], start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
                .is_empty(),
            "the miss stands"
        );
        links.key = Some(key);
        assert!(
            !links.outdated(key, start + MISS_TTL - Duration::from_millis(1)),
            "before the expiry the fast path stands"
        );
        assert!(
            links.outdated(key, start + MISS_TTL),
            "the expiry reads the rows again"
        );
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert!(
            links
                .scan(&[line("a.txt")], start + MISS_TTL)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
                .is_empty(),
            "the candidate is no link until the disk answered again"
        );
        let answers = ask(links.batch(), vec![dir.clone()], None);
        links.store(answers, std::slice::from_ref(&dir), start + MISS_TTL);
        assert_eq!(
            links
                .scan(&[line("a.txt")], start + MISS_TTL)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("a.txt")],
            "the file made after the miss is a link"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S1 (PR #1310, round 2): the deadline comes from the misses the scan
    /// reads: one scrolled out of view schedules no rescan, and a visible
    /// miss still does when it is up.
    #[test]
    fn a_miss_out_of_the_viewport_schedules_no_rescan() {
        let dir = folder("viewport", &[]);
        let start = Instant::now();
        let mut links = Links {
            folders: vec![dir.clone()],
            ..Default::default()
        };
        let scan = |links: &mut Links, text: &str, now: Instant| {
            assert!(links.scan(&[line(text)], now).is_empty());
            let answers = ask(links.batch(), vec![dir.clone()], None);
            links.store(answers, std::slice::from_ref(&dir), now);
        };
        // `b.txt` is asked at `start` and scrolled out of view; the others
        // are asked again when their misses are up, and stand at `later`.
        scan(&mut links, "a.txt b.txt", start);
        scan(&mut links, "a.txt c.txt", start + MISS_TTL);
        let later = start + MISS_TTL + Duration::from_secs(1);
        scan(&mut links, "a.txt c.txt", later);
        links.key = Some(1);
        assert!(
            !links.outdated(1, start + 2 * MISS_TTL - Duration::from_nanos(1)),
            "the miss out of view sets no deadline"
        );
        assert!(
            links.outdated(1, start + 2 * MISS_TTL),
            "the visible misses are asked again when they are up"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S3: a batch asked under a folder set the pane left and came back to
    /// is dropped: no candidate of it is in flight (the folder change
    /// cleared them), so its older miss cannot replace the hit the batch
    /// asked since stored, and the link stays.
    #[test]
    fn a_batch_asked_under_an_earlier_visit_to_the_same_folders_is_dropped() {
        let dir = folder("generation", &[]);
        let start = Instant::now();
        let mut links = Links {
            folders: vec![dir.clone()],
            ..Default::default()
        };
        let paths = |links: &mut Links| {
            links
                .scan(&[line("a.txt")], start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        assert!(paths(&mut links).is_empty());
        let stale = ask(links.batch(), vec![dir.clone()], None);
        assert_eq!(stale.answers, [("a.txt".to_string(), None)]);
        let other = folder("generation-other", &[]);
        links.folders = vec![other.clone()];
        assert!(paths(&mut links).is_empty());
        links.folders = vec![dir.clone()];
        assert!(
            paths(&mut links).is_empty(),
            "asked again under the first folders"
        );
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let fresh = ask(links.batch(), vec![dir.clone()], None);
        links.store(fresh, std::slice::from_ref(&dir), start);
        assert_eq!(paths(&mut links), [dir.join("a.txt")]);
        links.store(stale, std::slice::from_ref(&dir), start);
        assert_eq!(
            paths(&mut links),
            [dir.join("a.txt")],
            "the older miss does not replace the hit"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S3 (PR #1310), the other order: the older miss comes back while the
    /// batch asked since is in flight for the same key. It is dropped
    /// before it takes the key, and the fresh hit that follows is kept.
    #[test]
    fn an_older_miss_stored_before_the_fresh_hit_does_not_take_its_key() {
        let dir = folder("generation-first", &[]);
        let start = Instant::now();
        let mut links = Links {
            folders: vec![dir.clone()],
            ..Default::default()
        };
        let paths = |links: &mut Links| {
            links
                .scan(&[line("a.txt")], start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        assert!(paths(&mut links).is_empty());
        let stale = ask(links.batch(), vec![dir.clone()], None);
        let other = folder("generation-first-other", &[]);
        links.folders = vec![other.clone()];
        assert!(paths(&mut links).is_empty());
        links.folders = vec![dir.clone()];
        assert!(paths(&mut links).is_empty());
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let fresh = ask(links.batch(), vec![dir.clone()], None);
        assert_eq!(
            fresh
                .answers
                .iter()
                .map(|(_, found)| found.is_some())
                .collect::<Vec<_>>(),
            [true],
            "the batch asked since finds the file"
        );
        links.store(stale, std::slice::from_ref(&dir), start);
        assert!(paths(&mut links).is_empty(), "the older miss is no link");
        links.store(fresh, std::slice::from_ref(&dir), start);
        assert_eq!(
            paths(&mut links),
            [dir.join("a.txt")],
            "the fresh hit is kept: the older miss did not take its key"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S17 (PR #1310): a file that is no regular file and no folder (a
    /// socket here, as a named pipe) is no link: reading it could wait.
    #[cfg(unix)]
    #[test]
    fn a_file_that_is_no_regular_file_is_no_link() {
        let dir = folder("nonregular", &[]);
        let _socket = std::os::unix::net::UnixListener::bind(dir.join("pipe.txt")).unwrap();
        assert!(linked("see pipe.txt here", &dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S20 (PR #1310): a pane's scan looks for no repository root: the root
    /// is asked for with the frame's batch, and found it is read in from
    /// the next frame on; one found for folders the pane left is not kept.
    /// A frame that asks on the calling thread (a test's) finds it at once.
    #[test]
    fn a_panes_scan_asks_for_the_repository_root_and_takes_it_when_told() {
        let Some(root) = repository("root-off-thread", &["src/main.rs"]) else {
            return;
        };
        let start = Instant::now();
        let lines = [line("--- a/src/main.rs")];
        let paths = |links: &mut Links| {
            links
                .scan(&lines, start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        let mut links = Links {
            folders: vec![root.clone()],
            ..Default::default()
        };
        assert!(paths(&mut links).is_empty(), "no root, no link yet");
        assert!(
            links.root.is_none(),
            "the scan looks for no root: the pane asks off the UI thread"
        );
        let (folders, visit) = links.pending_root().unwrap();
        assert_eq!(folders, std::slice::from_ref(&root));
        assert!(
            links.pending_root().is_none(),
            "asked for once, until the folders change"
        );
        links.found_root(Some(root.clone()), visit);
        // The next frame reads the header against the root, and asks.
        assert!(paths(&mut links).is_empty());
        let folders = vec![root.clone()];
        let answers = ask(links.batch(), folders.clone(), None);
        links.store(answers, &folders, start);
        assert_eq!(
            paths(&mut links),
            [root.join("src/main.rs")],
            "the root told is read in from the next frame on"
        );
        // The frame that asks on the calling thread finds the root at once.
        let mut blocking = Links::in_folder(Some(root.clone()));
        assert_eq!(
            paths(&mut blocking),
            [root.join("src/main.rs")],
            "a frame asking on the calling thread finds the root at once"
        );
        let other = folder("root-off-thread-other", &[]);
        links.folders = vec![other.clone()];
        assert!(paths(&mut links).is_empty());
        // A root found for folders the pane left is not the pane's.
        links.found_root(Some(root.clone()), visit);
        assert!(links.root.is_none(), "not kept for other folders");
        let (folders, _) = links.pending_root().unwrap();
        assert_eq!(folders, std::slice::from_ref(&other), "asked for again");
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S2 (PR #1310, round 2): a root asked for under an earlier visit to
    /// the same folders is dropped. The pane left the folders and came
    /// back after `.git` appeared; the visit's own lookup stored the root,
    /// and the older result, no root, cannot replace it.
    #[test]
    fn a_root_asked_under_an_earlier_visit_to_the_same_folders_is_dropped() {
        let dir = folder("visit-root", &["src/main.rs"]);
        let start = Instant::now();
        let lines = [line("--- a/src/main.rs")];
        let paths = |links: &mut Links| {
            links
                .scan(&lines, start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        let mut links = Links {
            folders: vec![dir.clone()],
            ..Default::default()
        };
        assert!(paths(&mut links).is_empty());
        let (folders, earlier) = links.pending_root().unwrap();
        let earlier_root = repository_root_of(&folders);
        assert_eq!(earlier_root, None, "no .git on the first visit");
        let other = folder("visit-root-other", &[]);
        links.folders = vec![other.clone()];
        assert!(paths(&mut links).is_empty());
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        links.folders = vec![dir.clone()];
        assert!(paths(&mut links).is_empty());
        let (folders, visit) = links.pending_root().unwrap();
        let root = repository_root_of(&folders);
        links.found_root(root, visit);
        // The next frame reads the header against the root, and asks.
        assert!(paths(&mut links).is_empty());
        let answers = ask(links.batch(), links.folders.clone(), None);
        links.store(answers, &links.folders.clone(), start);
        assert_eq!(paths(&mut links), [dir.join("src/main.rs")]);
        links.found_root(earlier_root, earlier);
        assert_eq!(
            paths(&mut links),
            [dir.join("src/main.rs")],
            "the earlier visit's result does not remove the root"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// S9 (PR #1310, round 2): a live pane seeks the repository root in its
    /// fallback folders, in order, as its scan does on the calling thread:
    /// the foreground folder is outside a repository, the pane's starting
    /// one inside one.
    #[test]
    fn the_repository_root_is_sought_in_the_fallback_folders_in_order() {
        let Some(root) = repository("fallback-root", &["src/main.rs"]) else {
            return;
        };
        let plain = folder("fallback-plain", &[]);
        let start = Instant::now();
        let lines = [line("--- a/src/main.rs")];
        let paths = |links: &mut Links| {
            links
                .scan(&lines, start)
                .iter()
                .map(|span| span.path.clone())
                .collect::<Vec<_>>()
        };
        let mut links = Links {
            folders: vec![plain.clone(), root.clone()],
            ..Default::default()
        };
        assert!(paths(&mut links).is_empty(), "no root, no link yet");
        let (folders, visit) = links.pending_root().unwrap();
        assert_eq!(
            folders,
            [plain.clone(), root.clone()],
            "every folder is asked, in order"
        );
        let found = repository_root_of(&folders);
        links.found_root(found, visit);
        assert!(paths(&mut links).is_empty());
        let answers = ask(links.batch(), links.folders.clone(), None);
        links.store(answers, &links.folders.clone(), start);
        assert_eq!(
            paths(&mut links),
            [root.join("src/main.rs")],
            "the fallback folder's root links the header"
        );
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&plain).unwrap();
    }

    /// S24 (PR #1310): a viewport naming more candidates than the cache
    /// keeps settles: the answers of the scan stay past the cap, so the
    /// next scan asks for none of them again; answers a scan no longer
    /// names still go first once the cap is passed.
    #[test]
    fn a_viewport_with_more_candidates_than_the_cap_settles_after_one_batch() {
        let dir = folder("settles", &[]);
        let start = Instant::now();
        let mut seen = Seen::default();
        let folders = [dir.clone()];
        let keys: Vec<String> = (0..MAX_SEEN + 1).map(|n| format!("k{n}.txt")).collect();
        // One scan over a viewport naming more candidates than the cap keeps.
        seen.at(start);
        for key in &keys {
            assert!(seen.answer(key.clone(), &folders, None).is_none());
        }
        let asked = seen.batch();
        assert_eq!(asked.len(), MAX_SEEN + 1);
        seen.store(asked.into_iter().map(|key| (key, None)).collect(), start);
        // The same viewport again: nothing is asked for.
        seen.at(start);
        for key in &keys {
            seen.answer(key.clone(), &folders, None);
        }
        assert!(
            seen.batch().is_empty(),
            "no answer the viewport needs was evicted"
        );
        assert_eq!(seen.answers.len(), MAX_SEEN + 1);
        // A new scan: its answers go in, and the ones it no longer names go out.
        seen.at(start);
        assert!(seen.answer("new.txt".to_string(), &folders, None).is_none());
        assert_eq!(seen.batch(), ["new.txt".to_string()]);
        seen.store(vec![("new.txt".to_string(), None)], start);
        assert_eq!(seen.answers.len(), MAX_SEEN + 1, "the cap still holds");
        assert!(
            !seen.answers.contains_key("k0.txt"),
            "the answer the last scan touched first goes"
        );
        assert!(seen.answers.contains_key("new.txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S16 (PR #1310): the system's opener may have a page it only shows,
    /// not an executable one, nor a link to a file it would run or does
    /// not only show; nor a source file, which the viewer shows.
    #[cfg(unix)]
    #[test]
    fn the_system_opener_may_have_a_page_it_only_shows() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = folder("system-opens", &["page.html", "tool.sh", "src/main.rs"]);
        let page = dir.join("page.html");
        assert!(system_opens(&page), "a page is shown by its default app");
        assert!(
            !system_opens(&dir.join("src/main.rs")),
            "a source file is the viewer's"
        );
        assert!(!system_opens(&dir.join("missing.html")), "nothing");
        let set = |name: &str, mode: u32| {
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode))
                .unwrap();
        };
        set("page.html", 0o755);
        assert!(!system_opens(&page), "an executable page may run");
        set("page.html", 0o644);
        std::os::unix::fs::symlink("tool.sh", dir.join("link.html")).unwrap();
        assert!(
            !system_opens(&dir.join("link.html")),
            "a page that points to a file the opener may not have"
        );
        std::os::unix::fs::symlink("page.html", dir.join("alias.html")).unwrap();
        assert!(
            system_opens(&dir.join("alias.html")),
            "one that points to a page"
        );
        assert!(system_opens(&dir), "a folder is the file manager's");
        std::fs::create_dir_all(dir.join("Tool.app")).unwrap();
        assert!(
            !system_opens(&dir.join("Tool.app")),
            "a folder an opener would launch"
        );
        // A hit is a link until its TTL is up: a page swapped for something
        // that is no regular file since the scan may still be clicked.
        // A socket's name is capped (`SUN_LEN`: 103 bytes with its NUL on
        // macOS; Linux's is larger), and under a long temporary folder the
        // page's own name does not fit: the socket lives one folder up, in
        // a name of its own, so the test holds under any `TMPDIR`.
        const SUN_LEN: usize = 104;
        let swapped = std::env::temp_dir().join(format!("gs-sock-{}.html", std::process::id()));
        std::fs::write(&swapped, b"x").unwrap();
        assert!(system_opens(&swapped), "a page while it is one");
        std::fs::remove_file(&swapped).unwrap();
        assert!(
            swapped.as_os_str().len() < SUN_LEN,
            "the socket's name fits: {}",
            swapped.display()
        );
        std::os::unix::net::UnixListener::bind(&swapped).unwrap();
        assert!(!system_opens(&swapped), "a socket that kept a page's name");
        std::fs::remove_file(&swapped).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
