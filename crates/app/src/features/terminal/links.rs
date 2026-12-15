//! The file links of the visible rows: each path a logical line names,
//! cut from the line's text and kept when it exists on disk, with the
//! cells it is drawn on and where a click opens it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
    /// The shell's folder, where a relative link points (`None`: none).
    pub(super) cwd: Option<PathBuf>,
    /// The folder the disk was last asked under.
    asked_in: Option<PathBuf>,
    at: Option<Instant>,
    seen: HashMap<String, Option<Found>>,
    spans: Vec<LinkSpan>,
}

impl Links {
    /// Links under the shell's folder `cwd` (none without one): a frame's
    /// starting point, for a test.
    #[cfg(test)]
    pub(super) fn in_folder(cwd: Option<PathBuf>) -> Self {
        Self {
            cwd,
            ..Default::default()
        }
    }

    /// The links of `rows`: looked for again when the rows or the shell's
    /// folder change, or when the disk's answers are up.
    pub(super) fn get(&mut self, rows: &[Row<Square>]) -> &[LinkSpan] {
        let key = spans_key(rows, &[]);
        let fresh = self.at.is_some_and(|at| at.elapsed() < RECHECK);
        if self.key == Some(key) && fresh {
            return &self.spans;
        }
        // A new folder's paths are other ones; answers that are up are
        // asked again.
        if self.cwd != self.asked_in || !fresh {
            self.seen.clear();
        }
        if self.seen.len() >= MAX_SEEN {
            self.seen.clear();
        }
        self.asked_in = self.cwd.clone();
        self.at = Some(Instant::now());
        self.spans = self.cwd.clone().map_or_else(Vec::new, |cwd| {
            spans(
                &logical_lines(rows),
                &cwd,
                dirs::home_dir().as_deref(),
                &mut self.seen,
                rows.first().map_or(0, |row| row.inner.len()),
            )
        });
        self.key = Some(key);
        &self.spans
    }
    /// The link the pointer clicked, as the last frame found it.
    pub(super) fn span(&self, index: usize) -> Option<LinkSpan> {
        self.spans.get(index).cloned()
    }
}

/// The candidates of a logical line, as ranges of its characters: a
/// candidate is what stands between whitespace and the punctuation around
/// a path, without a trailing `:`, `.` or `;`.
pub(super) fn cut(text: &[char]) -> Vec<(usize, usize)> {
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

/// What ends a candidate wherever it is.
fn splits(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '`' | '[' | ']' | '{' | '}' | '(' | ')' | ',' | '\u{b7}' | '|' | '>'
        )
}

/// What ends a candidate only at its end.
fn trailing(c: char) -> bool {
    matches!(c, ':' | '.' | ';')
}

/// `text[from..to]` as a candidate, once what only trails is off it.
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
    cwd: &Path,
    home: Option<&Path>,
    seen: &mut HashMap<String, Option<Found>>,
    columns: usize,
) -> Vec<LinkSpan> {
    let mut spans = Vec::new();
    // S5: a row a TUI wrapped itself carries no wrap flag; the rows it
    // touches are cut again as one line, and only a candidate that crosses
    // where they meet is kept (the rest is cut below, once).
    for line in self_wrapped(lines, columns) {
        for (from, to) in cut(&line.text) {
            if !line.joins.iter().any(|&at| from < at && at < to) {
                continue;
            }
            link(
                &mut spans,
                (&line.text, &line.cells),
                from,
                to,
                cwd,
                home,
                seen,
            );
        }
    }
    for line in lines {
        for (from, to) in cut(&line.text) {
            link(
                &mut spans,
                (&line.text, &line.cells),
                from,
                to,
                cwd,
                home,
                seen,
            );
        }
    }
    spans
}

/// A candidate `text[from..to]` of a line, as a link when it exists on disk.
fn link(
    spans: &mut Vec<LinkSpan>,
    (text, cells): (&[char], &[(usize, usize, usize)]),
    from: usize,
    to: usize,
    cwd: &Path,
    home: Option<&Path>,
    seen: &mut HashMap<String, Option<Found>>,
) {
    let candidate: String = text[from..to].iter().collect();
    let found = seen
        .entry(candidate.clone())
        .or_insert_with(|| probe(&candidate, cwd, home))
        .clone();
    let Some((path, number, dir)) = found else {
        return;
    };
    spans.push(LinkSpan {
        path,
        line: number,
        dir,
        parts: runs(&cells[from..to]),
    });
}

/// Logical lines joined where a TUI wrapped a line itself: a row that is
/// full to its last column, ends without a space and is followed by a row
/// starting without one continues onto that row.
struct SelfWrapped {
    text: Vec<char>,
    cells: Vec<(usize, usize, usize)>,
    /// Where each joined row starts, in characters.
    joins: Vec<usize>,
}

fn self_wrapped(lines: &[LogicalLine], columns: usize) -> Vec<SelfWrapped> {
    let mut joined = Vec::new();
    let mut open: Option<SelfWrapped> = None;
    for pair in lines.windows(2) {
        let (row, next) = (&pair[0], &pair[1]);
        let full = row
            .cells
            .last()
            .is_some_and(|&(_, col, width)| col + width == columns);
        let touches = full
            && row.text.last().is_some_and(|c| !c.is_whitespace())
            && next.text.first().is_some_and(|c| !c.is_whitespace());
        let mut line = match open.take() {
            Some(line) => line,
            None if !touches => continue,
            None => SelfWrapped {
                text: row.text.clone(),
                cells: row.cells.clone(),
                joins: Vec::new(),
            },
        };
        if touches {
            line.joins.push(line.text.len());
            line.text.extend_from_slice(&next.text);
            line.cells.extend_from_slice(&next.cells);
            open = Some(line);
        } else {
            joined.push(line);
        }
    }
    if let Some(line) = open.take() {
        joined.push(line);
    }
    joined
}

/// Where `text` points under `cwd`, when that exists.
fn probe(text: &str, cwd: &Path, home: Option<&Path>) -> Option<Found> {
    let span = paths::resolve(text, cwd, home)?;
    let dir = std::fs::metadata(&span.path).ok()?.is_dir();
    Some((span.path, span.line, dir))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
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
    fn linked(text: &str, cwd: &Path) -> Vec<PathBuf> {
        let mut seen = HashMap::new();
        spans(&[line(text)], cwd, None, &mut seen, 80)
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
                "see", "src/a.rs", "src/b.rs", "src/c.rs", "d.rs", "e.rs", "x", "f.rs", "g.rs",
                "h.rs"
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
        assert_eq!(
            shown,
            ["done", "see", "a.rs:42", "b.rs:7:9", "c.rs", "tail", "d.rs"]
        );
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

    #[test]
    fn a_tilde_path_links_under_the_home_folder() {
        let home = folder("home", &["notes.txt"]);
        let mut seen = HashMap::new();
        let spans = spans(
            &[line("~/notes.txt")],
            Path::new("/nowhere"),
            Some(&home),
            &mut seen,
            80,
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
        let spans = spans(&[folded], &dir, None, &mut seen, 80);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].path, dir.join("ab/cd.rs"));
        assert_eq!(spans[0].parts, [(0, 3, 3), (1, 0, 5)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two rows of single-cell characters, the first ending on its last
    /// column: what a TUI leaves when it wraps a line itself.
    fn two_rows(first: &str, rest: &str) -> [LogicalLine; 2] {
        let mut cells: Vec<(usize, usize, usize)> = (0..first.len()).map(|i| (0, i, 1)).collect();
        cells.extend((0..rest.len()).map(|i| (1, i, 1)));
        let cut = first.len();
        [
            LogicalLine {
                text: first.chars().collect(),
                cells: cells[..cut].to_vec(),
            },
            LogicalLine {
                text: rest.chars().collect(),
                cells: cells[cut..].to_vec(),
            },
        ]
    }

    /// S5: a path a TUI wrapped itself, so with no wrap flag: the row ends
    /// on the last column and the next starts without a space.
    #[test]
    fn a_path_a_tui_wrapped_itself_is_one_link_over_both_rows() {
        let home = folder(
            "tuwrapped",
            &["Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs"],
        );
        let first = "read  ~/Dev/github/gentle-shell-gpui/crates/app/src/features/termin";
        let rest = "al/mod.rs:668-697";
        let mut seen = HashMap::new();
        let spans = spans(
            &two_rows(first, rest),
            Path::new("/nowhere"),
            Some(&home),
            &mut seen,
            first.len(),
        );
        assert_eq!(spans.len(), 1, "the path over two rows is one link");
        assert_eq!(
            spans[0].path,
            home.join("Dev/github/gentle-shell-gpui/crates/app/src/features/terminal/mod.rs")
        );
        assert_eq!(spans[0].line, Some(668));
        assert_eq!(
            spans[0].parts,
            [(0, 6, first.len() - 6), (1, 0, rest.len())]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// S5: two full rows that touch but make no path on disk stay two lines:
    /// the false join is not a link, and a path the first row really ends
    /// with still is one.
    #[test]
    fn two_full_rows_that_make_no_path_are_not_a_link() {
        let dir = folder("tworows", &["src/main.rs"]);
        let over = |first: &str, rest: &str| {
            let mut seen = HashMap::new();
            spans(&two_rows(first, rest), &dir, None, &mut seen, first.len())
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
