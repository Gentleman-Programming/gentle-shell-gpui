//! The file links of the visible rows: each path a logical line names,
//! cut from the line's text and kept when it exists on disk, with the
//! cells it is drawn on and where a click opens it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

use gentle_core::markdown::paths;
use rio_vt::crosswords::grid::row::Row;
use rio_vt::crosswords::square::Square;

use super::card::{LogicalLine, logical_lines, runs, spans_key};

/// How long the disk's answer about a candidate stands: a repaint never
/// asks the disk; a file made after it was asked is a link within this.
const RECHECK: Duration = Duration::from_secs(5);
const MAX_SEEN: usize = 1024;

/// What the disk said of a candidate: where it points, and whether it is
/// a folder.
type Found = (PathBuf, Option<u32>, bool);

/// A path the visible rows name, and the cells they draw it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkSpan {
    pub(super) path: PathBuf,
    pub(super) line: Option<u32>,
    pub(super) dir: bool,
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
}

impl LinkSpan {
    /// S6: a web page in the browser, a folder in the file manager, any
    /// other file in the viewer.
    pub(super) fn target(&self) -> Target {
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

/// The links of the last frame: looked for again only when the rows or
/// the shell's folder change, or the disk's answers are up.
#[derive(Default)]
pub(super) struct Links {
    key: Option<u64>,
    /// The folders a relative link is read in, in order: the foreground
    /// program's, the shell's, the pane's starting one (`[]`: none).
    pub(super) folders: Vec<PathBuf>,
    /// The folders the disk was last asked under.
    asked_in: Vec<PathBuf>,
    at: Option<Instant>,
    seen: HashMap<String, Option<Found>>,
    spans: Vec<LinkSpan>,
}

impl Links {
    /// Links read in the folder `cwd` alone (none without one): a frame's
    /// starting point, for a test.
    #[cfg(test)]
    pub(super) fn in_folder(cwd: Option<PathBuf>) -> Self {
        Self {
            folders: cwd.into_iter().collect(),
            ..Default::default()
        }
    }

    /// The links of `rows`: looked for again when the rows or the folders
    /// change, or when the disk's answers are up.
    pub(super) fn get(&mut self, rows: &[Row<Square>]) -> &[LinkSpan] {
        let key = spans_key(rows, &[]);
        let fresh = self.at.is_some_and(|at| at.elapsed() < RECHECK);
        if self.key == Some(key) && fresh && self.asked_in == self.folders {
            return &self.spans;
        }
        // Other folders name other paths; answers that are up are asked
        // again.
        if self.asked_in != self.folders || !fresh {
            self.seen.clear();
        }
        if self.seen.len() >= MAX_SEEN {
            self.seen.clear();
        }
        self.asked_in = self.folders.clone();
        self.at = Some(Instant::now());
        self.spans = if self.folders.is_empty() {
            Vec::new()
        } else {
            spans(
                &logical_lines(rows),
                &self.folders,
                dirs::home_dir().as_deref(),
                &mut self.seen,
            )
        };
        self.key = Some(key);
        &self.spans
    }
    /// The link the pointer clicked, as the last frame found it.
    pub(super) fn span(&self, index: usize) -> Option<LinkSpan> {
        self.spans.get(index).cloned()
    }
}

/// The candidates of a logical line, as ranges of its characters (S11):
/// the paths a regex finds from their root (Orca's port of VS Code's
/// detector), and the bare names with a dot. A match inside a URL scheme
/// is no path.
pub(super) fn cut(text: &[char]) -> Vec<(usize, usize)> {
    let mut candidates = Vec::new();
    let string: String = text.iter().collect();
    if string.contains(['/', '\\']) {
        candidates.extend(PATH.find_iter(&string).filter_map(|found| {
            let mut from = string[..found.start()].chars().count();
            let path = found.as_str();
            let mut to = from + path.chars().count();
            // 'psql:/a.sql': a word's last letter is no drive, and a match
            // inside a URL scheme is no path.
            let drive =
                path.starts_with(|c: char| c.is_ascii_alphabetic()) && path[1..].starts_with(':');
            let word =
                from > 0 && (text[from - 1] == '_' || text[from - 1].is_ascii_alphanumeric());
            if (drive && word) || SCHEME.is_match(&string[..found.start()]) {
                return None;
            }
            while from < to && LEADS.contains(&text[from]) {
                from += 1;
            }
            while to > from && TRAILS.contains(&text[to - 1]) {
                to -= 1;
            }
            (from < to).then_some((from, to))
        }));
    }
    // A bare name needs a dot; one inside a path's range is none.
    for (from, to) in words(text) {
        let word: String = text[from..to].iter().collect();
        let name = word.split_once(':').map_or(word.as_str(), |(name, _)| name);
        let bare =
            (2..=100).contains(&name.chars().count()) && name.contains('.') && BARE.is_match(&word);
        let inside = candidates.iter().any(|&(a, b)| a < to && from < b);
        if bare && !inside {
            candidates.push((from, to));
        }
    }
    candidates
}

/// A path from its root: '~', a separator, '.' or '..', a drive letter or a
/// word, then a separator; path characters; a line and a column.
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:~[\\/]|[\\/]|\.{1,2}[\\/]|[A-Za-z]:[\\/]|[\p{L}\p{N}\p{M}._-]+[\\/])[\p{L}\p{N}\p{M}._~\-/%+@\\()\[\]\u{30FB}\u{FF65}\u{301C}\u{FF5E}]*(?::\d+)?(?::\d+)?",
    )
    .unwrap()
});
/// A bare name, with its line and column.
static BARE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\.?[A-Za-z0-9_][A-Za-z0-9._+-]*(:\d+)?(:\d+)?$").unwrap());
/// The scheme a match sits in.
static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());
/// What only leads or trails a path.
const LEADS: [char; 5] = ['(', '[', '{', '"', '\''];
const TRAILS: [char; 9] = [')', ']', '}', '"', '\'', ',', ';', '.', ':'];

/// The words of a logical line, as ranges of its characters: what stands
/// between whitespace and the punctuation around a path, without a
/// trailing ':', '.' or ';'. The row joins are made of them.
fn words(text: &[char]) -> Vec<(usize, usize)> {
    let mut candidates = Vec::new();
    let mut start = None;
    for (at, &c) in text.iter().enumerate() {
        if splits(c) {
            if let Some(from) = start.take() {
                push(&mut candidates, text, from, at);
            }
        } else if start.is_none() {
            start = Some(at);
        }
    }
    if let Some(from) = start {
        push(&mut candidates, text, from, text.len());
    }
    candidates
}

/// What ends a word wherever it is.
fn splits(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '`' | '[' | ']' | '{' | '}' | '(' | ')' | ',' | '\u{b7}' | '|' | '>'
        )
}

/// What ends a word only at its end.
fn trailing(c: char) -> bool {
    matches!(c, ':' | '.' | ';')
}

/// `text[from..to]` as a word, once what only trails is off it.
fn push(candidates: &mut Vec<(usize, usize)>, text: &[char], from: usize, mut to: usize) {
    while to > from && trailing(text[to - 1]) {
        to -= 1;
    }
    if to > from {
        candidates.push((from, to));
    }
}
/// Whether the file is a web page.
fn is_web_page(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

/// The links of `lines` under `cwd`: each candidate that names
/// something on disk, with the cells it is drawn on. `seen` is the
/// disk's answer to each candidate asked before.
pub(super) fn spans(
    lines: &[LogicalLine],
    folders: &[PathBuf],
    home: Option<&Path>,
    seen: &mut HashMap<String, Option<Found>>,
) -> Vec<LinkSpan> {
    let mut spans = Vec::new();
    // Each line is cut once for its own links; the joins are made of its words.
    let cuts: Vec<Vec<(usize, usize)>> = lines.iter().map(|line| cut(&line.text)).collect();
    let row_words: Vec<Vec<(usize, usize)>> = lines.iter().map(|line| words(&line.text)).collect();
    for (line, cuts) in lines.iter().zip(&cuts) {
        for &(from, to) in cuts {
            link(&mut spans, line, from, to, folders, home, seen);
        }
    }
    // S5: a TUI wraps a line itself, so the row carries no wrap flag, and
    // other text (a label) may sit to the right of where it wrapped. A
    // word that ends at a space, followed directly by a row that starts
    // without one, is tried joined with that row's first word (and so on
    // over further rows, `heads`); only a join that exists on disk is a
    // link, so two lines that merely touch make none.
    let heads = heads(lines, &row_words);
    let joined_from = spans.len();
    for (at, line) in lines.iter().enumerate() {
        let Some((next, head)) = lines.get(at + 1).zip(heads.get(at + 1).cloned().flatten()) else {
            continue;
        };
        if !follows(next, line) {
            continue;
        }
        for &(from, to) in &row_words[at] {
            // A colon the words left off is the start of a line suffix that
            // the lower row completes (`links.rs:` then `176-310`).
            let colon = line.text.get(to) == Some(&':');
            if !(colon || to == line.text.len() || line.text[to].is_whitespace()) {
                continue;
            }
            let word: String = line.text[from..to + usize::from(colon)].iter().collect();
            let joined = format!("{word}{}", head.text);
            let found = seen
                .entry(joined.clone())
                .or_insert_with(|| probe(&joined, folders, home))
                .clone();
            let Some((path, number, dir)) = found else {
                continue;
            };
            let mut cells = line.cells[from..to + usize::from(colon)].to_vec();
            for &(index, from, to) in &head.pieces {
                cells.extend_from_slice(&lines[index].cells[from..to]);
            }
            spans.push(LinkSpan {
                path,
                line: number,
                dir,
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

/// A candidate `text[from..to]` of a line, as a link when it exists on disk.
fn link(
    spans: &mut Vec<LinkSpan>,
    line: &LogicalLine,
    from: usize,
    to: usize,
    folders: &[PathBuf],
    home: Option<&Path>,
    seen: &mut HashMap<String, Option<Found>>,
) {
    let candidate: String = line.text[from..to].iter().collect();
    let found = seen
        .entry(candidate.clone())
        .or_insert_with(|| probe(&candidate, folders, home))
        .clone();
    let Some((path, number, dir)) = found else {
        return;
    };
    spans.push(LinkSpan {
        path,
        line: number,
        dir,
        parts: runs(&line.cells[from..to]),
    });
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
fn heads(lines: &[LogicalLine], cuts: &[Vec<(usize, usize)>]) -> Vec<Option<Head>> {
    let mut heads: Vec<Option<Head>> = vec![None; lines.len()];
    for at in (0..lines.len()).rev() {
        let line = &lines[at];
        let shared = at > 0 && gutter(line).is_some() && gutter(&lines[at - 1]) == gutter(line);
        // Behind a shared gutter, its cell is no word to join.
        let Some(&(from, to)) = cuts[at]
            .iter()
            .find(|&&(from, _)| !shared || lead(line).is_none_or(|at| from > at))
        else {
            continue;
        };
        let mut head = Head {
            text: line.text[from..to].iter().collect(),
            pieces: vec![(at, from, to)],
        };
        let wraps = to == line.text.len() || line.text[to].is_whitespace();
        let continues = lines.get(at + 1).is_some_and(|next| follows(next, line));
        if let Some(next) = heads
            .get(at + 1)
            .and_then(Option::as_ref)
            .filter(|_| wraps && continues)
        {
            head.text.push_str(&next.text);
            head.pieces.extend_from_slice(&next.pieces);
        }
        heads[at] = Some(head);
    }
    heads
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

/// Where `text` points: in the first of `folders` that has it. A path
/// with its own root (`~/x`, `/x`) is read once, in the first folder.
fn probe(text: &str, folders: &[PathBuf], home: Option<&Path>) -> Option<Found> {
    folders.iter().find_map(|cwd| {
        let span = paths::resolve(text, cwd, home)?;
        let dir = std::fs::metadata(&span.path).ok()?.is_dir();
        Some((span.path, span.line, dir))
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        }
    }

    /// What a line links: where each link points.
    fn linked(text: &str, cwd: &PathBuf) -> Vec<PathBuf> {
        let mut seen = HashMap::new();
        spans(&[line(text)], std::slice::from_ref(cwd), None, &mut seen)
            .iter()
            .map(|span| span.path.clone())
            .collect()
    }

    #[test]
    fn candidates_are_cut_at_whitespace_quotes_brackets_and_punctuation() {
        let text: Vec<char> =
            "see src/a.rs, \"src/b.rs\" (src/c.rs) [d.rs] {e.rs} x·f.rs|g.rs > h.rs"
                .chars()
                .collect();
        let shown: Vec<String> = cut(&text)
            .iter()
            .map(|(s, e)| text[*s..*e].iter().collect())
            .collect();
        assert_eq!(
            shown,
            [
                "src/a.rs", "src/b.rs", "src/c.rs", "d.rs", "e.rs", "f.rs", "g.rs", "h.rs"
            ]
        );
    }

    #[test]
    fn a_trailing_colon_dot_or_semicolon_is_not_part_of_a_candidate() {
        let text: Vec<char> = "done. see a.rs:42, b.rs:7:9; c.rs... tail: d.rs;"
            .chars()
            .collect();
        let shown: Vec<String> = cut(&text)
            .iter()
            .map(|(s, e)| text[*s..*e].iter().collect())
            .collect();
        assert_eq!(shown, ["a.rs:42", "b.rs:7:9", "c.rs", "d.rs"]);
    }

    /// What a line's candidates say.
    fn shown(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        cut(&chars)
            .iter()
            .map(|(s, e)| chars[*s..*e].iter().collect())
            .collect()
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
    }

    /// S11: a bare name is a candidate only with a dot, 2 to 100 characters.
    #[test]
    fn a_bare_name_needs_a_dot() {
        assert_eq!(shown("readme.txt"), ["readme.txt"]);
        assert_eq!(shown("Makefile"), Vec::<String>::new());
        assert_eq!(shown("a"), Vec::<String>::new());
        assert_eq!(shown("see notes.md:3 now"), ["notes.md:3"]);
    }

    /// S11: a bare name is a link when it exists, also on a row with no
    /// separator (which is not scanned for paths with one).
    #[test]
    fn a_bare_name_that_exists_is_a_link_on_a_row_without_a_separator() {
        let dir = folder("bare", &["readme.txt", "Makefile"]);
        assert_eq!(linked("readme.txt", &dir), [dir.join("readme.txt")]);
        assert_eq!(linked("Makefile", &dir), Vec::<PathBuf>::new());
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
        let mut seen = HashMap::new();
        let found = spans(
            &[line("src/main.rs, docs/guide.md and shared.txt")],
            &folders,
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
        let mut seen = HashMap::new();
        let spans = spans(
            &[line("~/notes.txt")],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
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
        };
        let mut seen = HashMap::new();
        let spans = spans(&[folded], std::slice::from_ref(&dir), None, &mut seen);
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
            let mut seen = HashMap::new();
            let spans = spans(
                &[row(&format!("{first}  ctrl+o to expand"), 0), row(&rest, 1)],
                std::slice::from_ref(&PathBuf::from("/nowhere")),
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
        let mut seen = HashMap::new();
        let spans = spans(
            &[row(first, 0), row(rest, 1)],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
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
        let mut seen = HashMap::new();
        let spans = spans(
            &lines,
            std::slice::from_ref(&PathBuf::from("/nowhere")),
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
            let mut seen = HashMap::new();
            spans(
                &[row(first, 0), row(rest, 1)],
                std::slice::from_ref(&PathBuf::from("/nowhere")),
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

    /// S5: two rows that touch but make no path on disk stay two lines:
    /// the false join is not a link, and a path the first row really ends
    /// with still is one.
    #[test]
    fn two_full_rows_that_make_no_path_are_not_a_link() {
        let dir = folder("tworows", &["src/main.rs"]);
        let over = |first: &str, rest: &str| {
            let mut seen = HashMap::new();
            spans(
                &two_rows(first, rest),
                std::slice::from_ref(&dir),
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
        let mut seen = HashMap::new();
        let spans = spans(
            &[line(&text)],
            std::slice::from_ref(&PathBuf::from("/nowhere")),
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
}
