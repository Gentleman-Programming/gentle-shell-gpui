//! The changes of one file's unified patch: each contiguous run of removed
//! and added lines inside a hunk, with where it sits on both sides. The diff
//! header's count and its previous/next buttons use these.

/// One difference: a run of `-`/`+` lines. Lines are 1-based. A side with
/// length 0 holds nothing there; its start is the line the other side's run
/// sits before (where a deletion happened, or an addition was made).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub original_start: u32,
    pub original_len: u32,
    pub local_start: u32,
    pub local_len: u32,
}

/// Which side of the diff a line number belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Original,
    Local,
}

impl Change {
    /// Where the diff scrolls to for this change: its first Local line, or
    /// for a pure deletion the first removed line (the Local side has none).
    pub fn focus(&self) -> (Side, u32) {
        if self.local_len > 0 {
            (Side::Local, self.local_start)
        } else {
            (Side::Original, self.original_start)
        }
    }

    /// The Local line the editor opens at (1-based).
    pub fn edit_line(&self) -> u32 {
        self.local_start.max(1)
    }

    /// What the change did: added lines, removed lines, or both.
    pub fn kind(&self) -> Kind {
        match (self.original_len > 0, self.local_len > 0) {
            (false, _) => Kind::Added,
            (true, false) => Kind::Removed,
            (true, true) => Kind::Modified,
        }
    }

    fn distance(&self, side: Side, line: u32) -> u32 {
        let (start, len) = match side {
            Side::Original => (self.original_start, self.original_len),
            Side::Local => (self.local_start, self.local_len),
        };
        if len > 0 && (start..start + len).contains(&line) {
            0
        } else if len > 0 && line >= start + len {
            // Past the run: measure from its last line, not its start.
            (line - (start + len - 1)).max(1)
        } else {
            line.abs_diff(start).max(1)
        }
    }
}

/// The change a previous/next step reaches from `current` among `len`
/// changes, wrapping at both ends. With no current change the first one is
/// current (the diff opens showing it), so next is the second and previous
/// the last. `None` when there are no changes.
pub fn step(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let at = current.unwrap_or(0).min(len - 1);
    Some(if forward {
        (at + 1) % len
    } else {
        (at + len - 1) % len
    })
}

/// The change a clicked line belongs to: the one containing it, else the
/// closest one on that side.
pub fn nearest(changes: &[Change], side: Side, line: u32) -> Option<usize> {
    changes
        .iter()
        .enumerate()
        .min_by_key(|(_, change)| change.distance(side, line))
        .map(|(index, _)| index)
}

/// Reads `patch` (a unified diff of one file) and returns its changes in
/// order. Only the first file counts: a pathspec with a glob can make git
/// emit several, and the viewer shows the first.
pub fn changes(patch: &str) -> Vec<Change> {
    let mut found = Vec::new();
    let (mut orig, mut local) = (0u32, 0u32);
    let mut in_hunk = false;
    let mut run: Option<Change> = None;
    for line in patch.lines() {
        // Hunk lines start with ' ', '+', '-' or '\\', so this is a file header.
        if line.starts_with("diff --git ") && (in_hunk || run.is_some()) {
            break;
        }
        if let Some((o, l)) = hunk_start(line) {
            found.extend(run.take());
            (orig, local, in_hunk) = (o, l, true);
            continue;
        }
        if !in_hunk {
            continue;
        }
        match line.as_bytes().first() {
            Some(b'-') => {
                let c = run.get_or_insert(Change {
                    original_start: orig,
                    original_len: 0,
                    local_start: local,
                    local_len: 0,
                });
                c.original_len += 1;
                orig += 1;
            }
            Some(b'+') => {
                let c = run.get_or_insert(Change {
                    original_start: orig,
                    original_len: 0,
                    local_start: local,
                    local_len: 0,
                });
                c.local_len += 1;
                local += 1;
            }
            Some(b'\\') => {}
            _ => {
                found.extend(run.take());
                orig += 1;
                local += 1;
            }
        }
    }
    found.extend(run);
    found
}

/// What a change did, for the overview stripe's color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    Modified,
}

/// One change on the overview stripe: where it sits as fractions (0..=1) of
/// the file's length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    pub top: f32,
    pub height: f32,
}

/// The stripe's mark for each change, in order, over a file of `total_lines`
/// Local lines (a patch that reaches further stretches it). A change spans its
/// Local lines; a deletion sits at the line it happened before. No mark is
/// shorter than `min_height` or runs past the end.
pub fn marks(changes: &[Change], total_lines: u32, min_height: f32) -> Vec<Mark> {
    let total = changes
        .iter()
        .map(|c| c.local_start + c.local_len.saturating_sub(1))
        .fold(total_lines, u32::max)
        .max(1) as f32;
    let min_height = min_height.clamp(0.0, 1.0);
    changes
        .iter()
        .map(|c| {
            let kind = c.kind();
            let height = (c.local_len as f32 / total).max(min_height);
            let top = (c.local_start.saturating_sub(1) as f32 / total).min(1.0 - height);
            Mark { kind, top, height }
        })
        .collect()
}

/// How many Local lines the patch covers: the furthest line any hunk reaches.
/// With a full-context patch that is the whole file.
pub fn local_lines(patch: &str) -> u32 {
    patch
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("@@ -")?;
            let range = rest.split_once(" +")?.1.split(' ').next()?;
            let (first, count) = range.split_once(',').unwrap_or((range, "1"));
            let (first, count) = (first.parse::<u32>().ok()?, count.parse::<u32>().ok()?);
            Some((first + count).saturating_sub(1))
        })
        .max()
        .unwrap_or(0)
}

/// The whole lines of one side's `text` each change covers, as byte ranges
/// (line ends included, so empty lines still fill), with what happened to
/// them. A change with no lines on that side has no range.
pub fn bands(text: &str, changes: &[Change], side: Side) -> Vec<(Kind, std::ops::Range<usize>)> {
    // Where each line starts; the empty text after a final newline is no line.
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .filter(|&at| at < text.len())
        .collect();
    changes
        .iter()
        .filter_map(|change| {
            let (start, len) = match side {
                Side::Original => (change.original_start, change.original_len),
                Side::Local => (change.local_start, change.local_len),
            };
            if start == 0 || len == 0 {
                return None;
            }
            let first = *starts.get(start as usize - 1)?;
            let end = starts
                .get((start - 1).saturating_add(len) as usize)
                .copied()
                .unwrap_or(text.len());
            Some((change.kind(), first..end))
        })
        .collect()
}

/// Which of the compare view's two editors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Left,
    Right,
}

impl Pane {
    fn index(self) -> usize {
        match self {
            Pane::Left => 0,
            Pane::Right => 1,
        }
    }
}

/// Keeps two editors' vertical scroll in step without feeding back: an editor
/// reports its offset after each update, and this says what the other should
/// be set to, if anything.
///
/// Setting an editor's offset notifies it at once, while the offset only
/// applies at its next layout: the first report after a set is what it had
/// before, so it is skipped; the one after is the offset it ended on.
#[derive(Debug, Default)]
pub struct ScrollMirror {
    /// The last offset each editor is known to be at (reported, or set).
    seen: [Option<f32>; 2],
    /// An editor that was just set: its next report is not its own scroll.
    awaiting: [bool; 2],
}

impl ScrollMirror {
    /// `from` reports scroll offset `y`; the offset to set on the other
    /// editor, or `None` when `y` is not a scroll of its own.
    pub fn follow(&mut self, from: Pane, y: f32) -> Option<f32> {
        let near = |known: Option<f32>| known.is_some_and(|known| (known - y).abs() < 0.5);
        let (this, other) = (from.index(), 1 - from.index());
        if std::mem::take(&mut self.awaiting[this]) || near(self.seen[this]) {
            return None;
        }
        self.seen[this] = Some(y);
        if near(self.seen[other]) {
            return None;
        }
        self.seen[other] = Some(y);
        self.awaiting[other] = true;
        Some(y)
    }
}

/// What `git diff --no-index` over two files says (exit code `code`, `None`
/// when it was killed): 0 is identical, 1 is "they differ" (not an error).
pub fn no_index_changes(code: Option<i32>, stdout: &str) -> Result<Vec<Change>, String> {
    match code {
        Some(0) => Ok(Vec::new()),
        Some(1) => Ok(changes(stdout)),
        Some(code) => Err(format!("git diff exited with {code}")),
        None => Err("git diff was stopped".to_string()),
    }
}

/// How many lines a file's bytes hold: its newlines, plus an unterminated
/// last line. The stripe's length when the patch holds only part of the file.
pub fn count_lines(bytes: &[u8]) -> u32 {
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    let open_last = bytes.last().is_some_and(|&b| b != b'\n');
    (newlines + usize::from(open_last)) as u32
}

/// The two start lines of an `@@ -a[,b] +c[,d] @@` header.
fn hunk_start(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let new = rest.split(' ').next()?;
    // An empty range names the line before it, so the first line there is +1.
    let start = |range: &str| {
        let (first, count) = range.split_once(',').unwrap_or((range, "1"));
        Some(first.parse::<u32>().ok()? + u32::from(count == "0"))
    };
    Some((start(old)?, start(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(os: u32, ol: u32, ls: u32, ll: u32) -> Change {
        Change {
            original_start: os,
            original_len: ol,
            local_start: ls,
            local_len: ll,
        }
    }

    #[test]
    fn local_lines_cover_the_furthest_hunk() {
        assert_eq!(local_lines("@@ -1,200 +1,200 @@\n x\n"), 200);
        assert_eq!(
            local_lines("@@ -1,3 +1,3 @@\n x\n@@ -50,4 +60,10 @@\n x\n"),
            69
        );
        assert_eq!(local_lines("@@ -1 +1 @@\n-a\n+b\n"), 1);
        assert_eq!(local_lines("@@ -1,5 +0,0 @@\n-a\n"), 0);
        assert_eq!(local_lines(""), 0);
    }

    #[test]
    fn a_files_lines_are_counted_with_or_without_a_final_newline() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a\nb\n"), 2);
        assert_eq!(count_lines(b"a\nb"), 2);
        assert_eq!(count_lines(b"\n"), 1);
    }

    #[test]
    fn no_changes_leave_no_marks() {
        assert!(marks(&[], 100, 0.01).is_empty());
    }

    #[test]
    fn marks_sit_where_their_lines_are() {
        let found = marks(
            &[
                change(0, 0, 1, 10),
                change(0, 0, 51, 10),
                change(0, 0, 91, 10),
            ],
            100,
            0.01,
        );
        let at = |i: usize| (found[i].top, found[i].height);
        assert_eq!(at(0), (0.0, 0.1));
        assert_eq!(at(1), (0.5, 0.1));
        assert!((found[2].top - 0.9).abs() < 1e-6 && (found[2].height - 0.1).abs() < 1e-6);
    }

    #[test]
    fn a_deletion_and_a_one_line_change_stay_visible() {
        let found = marks(&[change(5, 3, 5, 0), change(0, 0, 50, 1)], 1000, 0.01);
        assert_eq!(found[0].kind, Kind::Removed);
        assert_eq!(found[0].height, 0.01);
        assert_eq!(found[1].height, 0.01);
        let last = marks(&[change(1, 1, 100, 1)], 100, 0.05)[0];
        assert!(last.top + last.height <= 1.0 + 1e-6);
    }

    #[test]
    fn kinds_follow_the_side_lengths() {
        let kinds: Vec<Kind> = marks(
            &[change(0, 0, 1, 2), change(3, 2, 3, 0), change(5, 1, 5, 2)],
            10,
            0.01,
        )
        .iter()
        .map(|m| m.kind)
        .collect();
        assert_eq!(kinds, [Kind::Added, Kind::Removed, Kind::Modified]);
    }

    const HEAD: &str = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n";

    #[test]
    fn no_patch_or_no_hunk_has_no_changes() {
        assert!(changes("").is_empty());
        assert!(changes(HEAD).is_empty());
        assert!(changes(&format!("{HEAD}@@ -1,2 +1,2 @@\n a\n b\n")).is_empty());
    }

    #[test]
    fn a_replaced_line_is_one_change_on_both_sides() {
        let p = format!("{HEAD}@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n");
        assert_eq!(changes(&p), vec![change(2, 1, 2, 1)]);
    }

    #[test]
    fn context_between_runs_makes_two_changes() {
        let p = format!("{HEAD}@@ -1,5 +1,5 @@\n a\n-b\n+B\n c\n-d\n+D\n e\n");
        assert_eq!(changes(&p), vec![change(2, 1, 2, 1), change(4, 1, 4, 1)]);
    }

    #[test]
    fn a_deletion_anchors_at_the_local_line_where_it_happened() {
        let p = format!("{HEAD}@@ -1,4 +1,2 @@\n a\n-b\n-c\n d\n");
        assert_eq!(changes(&p), vec![change(2, 2, 2, 0)]);
    }

    #[test]
    fn an_addition_has_no_original_lines() {
        let p = format!("{HEAD}@@ -1,2 +1,4 @@\n a\n+x\n+y\n b\n");
        assert_eq!(changes(&p), vec![change(2, 0, 2, 2)]);
    }

    #[test]
    fn each_hunk_starts_its_own_change() {
        let p = format!("{HEAD}@@ -1,2 +1,2 @@\n-a\n+A\n b\n@@ -10,2 +12,3 @@\n x\n+y\n z\n");
        assert_eq!(changes(&p), vec![change(1, 1, 1, 1), change(11, 0, 13, 1)]);
    }

    #[test]
    fn adjacent_hunks_do_not_merge_runs() {
        let p = format!("{HEAD}@@ -1,1 +1,1 @@\n-a\n+A\n@@ -2,1 +2,1 @@\n-b\n+B\n");
        assert_eq!(changes(&p).len(), 2);
    }

    #[test]
    fn no_newline_marker_keeps_a_run_whole() {
        let p = format!(
            "{HEAD}@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+B\n\\ No newline at end of file\n"
        );
        assert_eq!(changes(&p), vec![change(2, 1, 2, 1)]);
    }

    #[test]
    fn an_all_added_patch_is_one_change() {
        let p = "diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1,3 @@\n+a\n+b\n+c\n";
        assert_eq!(changes(p), vec![change(1, 0, 1, 3)]);
    }

    #[test]
    fn a_pure_deletion_patch_anchors_after_the_line_before() {
        let p = format!("{HEAD}@@ -4,2 +3,0 @@\n-a\n-b\n");
        assert_eq!(changes(&p), vec![change(4, 2, 4, 0)]);
    }

    #[test]
    fn stepping_wraps_and_starts_at_the_ends() {
        assert_eq!(step(None, 0, true), None);
        // The first change is current before any step: the diff shows it.
        assert_eq!(step(None, 3, true), Some(1));
        assert_eq!(step(None, 3, false), Some(2));
        assert_eq!(step(None, 1, true), Some(0));
        assert_eq!(step(None, 1, false), Some(0));
        assert_eq!(step(Some(2), 3, true), Some(0));
        assert_eq!(step(Some(0), 3, false), Some(2));
        assert_eq!(step(Some(1), 3, true), Some(2));
        assert_eq!(step(Some(1), 3, false), Some(0));
        assert_eq!(step(Some(0), 1, true), Some(0));
    }

    #[test]
    fn a_clicked_line_picks_its_change_or_the_closest() {
        let all = [change(2, 1, 2, 1), change(10, 0, 10, 3)];
        assert_eq!(nearest(&all, Side::Local, 12), Some(1));
        assert_eq!(nearest(&all, Side::Local, 2), Some(0));
        assert_eq!(nearest(&all, Side::Local, 4), Some(0));
        assert_eq!(nearest(&all, Side::Original, 9), Some(1));
        assert_eq!(nearest(&[], Side::Local, 1), None);
    }

    #[test]
    fn a_deletion_focuses_the_original_and_edits_at_its_local_anchor() {
        let deletion = change(5, 2, 4, 0);
        assert_eq!(deletion.focus(), (Side::Original, 5));
        assert_eq!(deletion.edit_line(), 4);
        assert_eq!(change(2, 1, 2, 1).focus(), (Side::Local, 2));
    }

    #[test]
    fn hunk_headers_without_counts_mean_one_line() {
        let p = format!("{HEAD}@@ -3 +3 @@\n-a\n+b\n");
        assert_eq!(changes(&p), vec![change(3, 1, 3, 1)]);
    }

    #[test]
    fn bands_cover_whole_lines_of_each_side() {
        let head = "a\nb\nc\nd\n";
        let local = "a\nB\nB2\nc\n";
        let changes = [change(2, 1, 2, 2), change(4, 1, 5, 0)];
        let left = bands(head, &changes, Side::Original);
        assert_eq!(left, vec![(Kind::Modified, 2..4), (Kind::Removed, 6..8)]);
        let right = bands(local, &changes, Side::Local);
        assert_eq!(right, vec![(Kind::Modified, 2..7)]);
        assert_eq!(&local[2..7], "B\nB2\n");
    }

    #[test]
    fn bands_keep_crlf_pairs_whole_and_end_at_a_last_line_without_newline() {
        let text = "a\r\nb\r\nc";
        let found = bands(text, &[change(0, 0, 2, 1), change(0, 0, 3, 1)], Side::Local);
        assert_eq!(found, vec![(Kind::Added, 3..6), (Kind::Added, 6..7)]);
        assert_eq!(&text[3..6], "b\r\n");
    }

    #[test]
    fn bands_skip_lines_the_text_does_not_have() {
        assert!(bands("a\n", &[change(0, 0, 5, 2)], Side::Local).is_empty());
        assert!(bands("", &[change(0, 0, 1, 1)], Side::Local).is_empty());
        assert!(bands("a\n", &[change(0, 0, 0, 1)], Side::Local).is_empty());
        // A line count that runs past the end clips to it.
        assert_eq!(
            bands("a\nb\n", &[change(0, 0, 2, 9)], Side::Local),
            vec![(Kind::Added, 2..4)]
        );
    }

    #[test]
    fn a_scroll_of_one_editor_moves_the_other_once() {
        let mut mirror = ScrollMirror::default();
        assert_eq!(mirror.follow(Pane::Left, -40.), Some(-40.));
        // The follower reports what it had before laying out, then the value
        // it was given: neither is a scroll of its own.
        assert_eq!(mirror.follow(Pane::Right, 0.), None);
        assert_eq!(mirror.follow(Pane::Right, -40.), None);
        // Same offset again (a cursor blink, a keystroke) moves nothing.
        assert_eq!(mirror.follow(Pane::Left, -40.), None);
        // Now the right one is scrolled by the user.
        assert_eq!(mirror.follow(Pane::Right, -90.), Some(-90.));
        assert_eq!(mirror.follow(Pane::Left, -40.), None);
        assert_eq!(mirror.follow(Pane::Left, -90.), None);
    }

    #[test]
    fn a_follower_that_cannot_go_as_far_pulls_the_driver_back_and_settles() {
        let mut mirror = ScrollMirror::default();
        assert_eq!(mirror.follow(Pane::Left, -500.), Some(-500.));
        assert_eq!(mirror.follow(Pane::Right, 0.), None);
        // The shorter right editor clamps; the left one follows it and stops.
        assert_eq!(mirror.follow(Pane::Right, -300.), Some(-300.));
        assert_eq!(mirror.follow(Pane::Left, -500.), None);
        assert_eq!(mirror.follow(Pane::Left, -300.), None);
        assert_eq!(mirror.follow(Pane::Right, -300.), None);
    }

    #[test]
    fn git_no_index_exit_codes() {
        let patch = format!("{HEAD}@@ -1 +1 @@\n-a\n+b\n");
        assert_eq!(no_index_changes(Some(0), ""), Ok(vec![]));
        assert_eq!(
            no_index_changes(Some(1), &patch),
            Ok(vec![change(1, 1, 1, 1)])
        );
        assert!(no_index_changes(Some(128), "").is_err());
        assert!(no_index_changes(None, &patch).is_err());
    }

    #[test]
    fn a_second_file_in_the_patch_adds_no_changes() {
        // A pathspec with a glob can match several files; only the first is shown.
        let p = format!(
            "{HEAD}@@ -1,2 +1,2 @@\n a\n-b\n+B\ndiff --git a/g b/g\nindex 1..2 100644\n--- a/g\n+++ b/g\n@@ -1,2 +1,2 @@\n-x\n+X\n y\n"
        );
        assert_eq!(changes(&p), vec![change(2, 1, 2, 1)]);
    }

    #[test]
    fn a_clicked_line_is_measured_from_the_nearest_edge_of_a_change() {
        let all = [change(2, 99, 2, 99), change(110, 1, 110, 1)];
        // One line past the first change, nine before the second.
        assert_eq!(nearest(&all, Side::Local, 101), Some(0));
        assert_eq!(nearest(&all, Side::Local, 106), Some(1));
        // A line before a change measures to its first line.
        assert_eq!(nearest(&all, Side::Local, 1), Some(0));
        // Inside still wins at zero.
        assert_eq!(nearest(&all, Side::Local, 110), Some(1));
    }
}
