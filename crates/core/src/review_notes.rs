//! Review notes: annotations a reviewer leaves on the working-tree diff
//! (a line, a range, a file or the whole review) and sends to the agent.
//!
//! Pure logic only: the model and its JSON document, relocating notes after
//! the file changed, the prompt sent to the agent, and counts. Reading and
//! writing the document lives in the app (`features/review/notes_store.rs`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The version written at the top of the JSON document.
pub const DOCUMENT_VERSION: u32 = 1;

/// Context lines kept on each side of the anchored lines.
pub const CONTEXT_LINES: usize = 2;

/// Most bytes of prompt one Send or Insert carries; the notes that do not fit
/// stay drafts for the next one.
pub const PROMPT_CAP: usize = 24_000;

/// Header of the prompt. It is sent to the agent, never shown in the UI, so it
/// is not translated and not in the locale catalogs. `{repo}` and `{batch}` are
/// replaced.
pub const PROMPT_HEADER: &str = "Code review notes for the repository \"{repo}\" (batch {batch}). \
Please address each numbered note below, editing the files directly. \
When you finish, say which note numbers you resolved.";

/// Most quoted code lines per note in the prompt.
pub const QUOTE_MAX_LINES: usize = 8;
/// Longest quoted code line in the prompt, in characters.
pub const QUOTE_MAX_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Original,
    Modified,
}

/// Where a note stands in the review's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StatusWire", into = "StatusWire")]
pub enum Status {
    Draft,
    Sent {
        batch: u32,
    },
    Resolved,
    Reopened,
    /// Its code is gone from the file. `was` is what it was before, which it
    /// goes back to if the code comes back; `None` for a note stored before
    /// that was remembered.
    Outdated {
        was: Option<Resting>,
    },
}

/// A status an Outdated note goes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resting {
    Draft,
    Sent { batch: u32 },
    Reopened,
}

impl Status {
    /// Outdated, remembering `from` (a Draft, Sent or Reopened note) to go
    /// back to.
    pub fn outdated_from(from: Status) -> Status {
        let was = match from {
            Status::Draft => Some(Resting::Draft),
            Status::Sent { batch } => Some(Resting::Sent { batch }),
            Status::Reopened => Some(Resting::Reopened),
            Status::Outdated { was } => was,
            Status::Resolved => None,
        };
        Status::Outdated { was }
    }

    /// Whether this is Outdated, whatever it was before.
    pub fn is_outdated(self) -> bool {
        matches!(self, Status::Outdated { .. })
    }
}

/// How [`Status`] is stored. A plain `"outdated"` is what older documents
/// hold, and still what an Outdated note that remembers nothing writes.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum StatusWire {
    Draft,
    Sent { batch: u32 },
    Resolved,
    Reopened,
    Outdated,
    OutdatedWas { was: Resting },
}

impl From<StatusWire> for Status {
    fn from(wire: StatusWire) -> Status {
        match wire {
            StatusWire::Draft => Status::Draft,
            StatusWire::Sent { batch } => Status::Sent { batch },
            StatusWire::Resolved => Status::Resolved,
            StatusWire::Reopened => Status::Reopened,
            StatusWire::Outdated => Status::Outdated { was: None },
            StatusWire::OutdatedWas { was } => Status::Outdated { was: Some(was) },
        }
    }
}

impl From<Status> for StatusWire {
    fn from(status: Status) -> StatusWire {
        match status {
            Status::Draft => StatusWire::Draft,
            Status::Sent { batch } => StatusWire::Sent { batch },
            Status::Resolved => StatusWire::Resolved,
            Status::Reopened => StatusWire::Reopened,
            Status::Outdated { was: None } => StatusWire::Outdated,
            Status::Outdated { was: Some(was) } => StatusWire::OutdatedWas { was },
        }
    }
}

/// A 1-based, inclusive range of lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

/// The text a note was written against, used to find it again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    /// The anchored lines.
    pub lines: Vec<String>,
    /// Up to [`CONTEXT_LINES`] lines before them.
    pub before: Vec<String>,
    /// Up to [`CONTEXT_LINES`] lines after them.
    pub after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    /// Repo-relative path; `None` for a note on the whole review.
    pub path: Option<String>,
    pub side: Side,
    /// `None` for file and review notes.
    pub lines: Option<LineRange>,
    /// The name of the kind as it was when the note was written.
    pub kind: String,
    pub text: String,
    pub anchor: Anchor,
    pub status: Status,
    /// What the reviewer added when reopening the note.
    pub follow_up: Option<String>,
    /// Creation order, monotonic within a repository's notes.
    pub created: u64,
    pub updated: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Document {
    version: u32,
    notes: Vec<Note>,
}

/// What the prompt holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    /// How many of the sendable notes are in `text`.
    pub fitted: usize,
}

/// Notes per status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusCounts {
    pub draft: usize,
    pub sent: usize,
    pub resolved: usize,
    pub reopened: usize,
    pub outdated: usize,
}

impl Anchor {
    /// The anchor of lines `range` (1-based, inclusive) of `text`.
    pub fn capture(text: &str, range: LineRange) -> Anchor {
        let lines = text
            .lines()
            .enumerate()
            .map(|(at, line)| (at as u32 + 1, line.to_string()))
            .collect();
        Self::capture_from(&lines, range)
    }

    /// The anchor of lines `range` (1-based, inclusive) of the `lines` known
    /// by number (see [`patch_side`]). The context stops where a line isn't
    /// known: it never joins lines that aren't neighbours.
    pub fn capture_from(lines: &BTreeMap<u32, String>, range: LineRange) -> Anchor {
        let (start, end) = (range.start.max(1), range.end.max(range.start).max(1));
        let own = |numbers: &mut dyn Iterator<Item = u32>| -> Vec<String> {
            numbers.map_while(|n| lines.get(&n).cloned()).collect()
        };
        let mut before = own(&mut (start.saturating_sub(CONTEXT_LINES as u32).max(1)..start).rev());
        before.reverse();
        Anchor {
            lines: (start..=end)
                .filter_map(|n| lines.get(&n).cloned())
                .collect(),
            before,
            after: own(&mut (end + 1..=end + CONTEXT_LINES as u32)),
        }
    }
}

/// The lines of one side of a unified `patch` (of one file) by line number:
/// the context and the lines that side owns (`+` for [`Side::Modified`], `-`
/// for [`Side::Original`]). The text a diff shows, whatever the file holds now.
pub fn patch_side(patch: &str, side: Side) -> BTreeMap<u32, String> {
    let mut lines = BTreeMap::new();
    let (mut original, mut modified) = (0u32, 0u32);
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@ -") {
            let start = |part: &str| -> Option<u32> {
                part.trim_start_matches('+').split(',').next()?.parse().ok()
            };
            let mut parts = rest.split(' ');
            let (old, new) = (parts.next().and_then(start), parts.next().and_then(start));
            in_hunk = old.is_some() && new.is_some();
            (original, modified) = (old.unwrap_or(0), new.unwrap_or(0));
            continue;
        }
        // A new file's header: no hunk content starts with "diff " (it would
        // have a mark in front).
        if line.starts_with("diff ") {
            in_hunk = false;
        }
        if !in_hunk {
            continue;
        }
        let (mark, text) = line.split_at(line.chars().next().map_or(0, char::len_utf8));
        match mark {
            "-" => {
                if side == Side::Original {
                    lines.insert(original, text.to_string());
                }
                original += 1;
            }
            "+" => {
                if side == Side::Modified {
                    lines.insert(modified, text.to_string());
                }
                modified += 1;
            }
            "\\" => {}
            _ => {
                let at = if side == Side::Original {
                    original
                } else {
                    modified
                };
                lines.insert(at, text.to_string());
                original += 1;
                modified += 1;
            }
        }
    }
    lines
}

/// The JSON document for `notes`.
pub fn to_json(notes: &[Note]) -> String {
    let doc = Document {
        version: DOCUMENT_VERSION,
        notes: notes.to_vec(),
    };
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}

/// The notes in a JSON document. A newer version than this build knows, or
/// anything that isn't a document, is an error.
pub fn parse(text: &str) -> Result<Vec<Note>, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing version")?;
    if version > u64::from(DOCUMENT_VERSION) {
        return Err(format!("unsupported version {version}"));
    }
    let doc: Document = serde_json::from_value(value).map_err(|e| e.to_string())?;
    Ok(doc.notes)
}

/// The `created` value for the next note.
pub fn next_order(notes: &[Note]) -> u64 {
    notes.iter().map(|n| n.created).max().map_or(1, |m| m + 1)
}

/// A stable name for a repository root, for its file name (FNV-1a, 16 hex
/// digits; `DefaultHasher` is not stable across releases).
pub fn repo_key(root: &str) -> String {
    repo_key_bytes(root.as_bytes())
}

/// [`repo_key`] over raw path bytes, so roots that are not valid UTF-8 stay
/// distinct. A UTF-8 root gets the same key as [`repo_key`].
pub fn repo_key_bytes(root: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in root {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Draft and Reopened notes: the ones a send includes.
pub fn sendable(notes: &[Note]) -> Vec<&Note> {
    notes
        .iter()
        .filter(|n| matches!(n.status, Status::Draft | Status::Reopened))
        .collect()
}

pub fn status_counts(notes: &[Note]) -> StatusCounts {
    let mut c = StatusCounts::default();
    for n in notes {
        match n.status {
            Status::Draft => c.draft += 1,
            Status::Sent { .. } => c.sent += 1,
            Status::Resolved => c.resolved += 1,
            Status::Reopened => c.reopened += 1,
            Status::Outdated { .. } => c.outdated += 1,
        }
    }
    c
}

/// Notes per file path (review notes have no file).
pub fn file_counts(notes: &[Note]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for path in notes.iter().filter_map(|n| n.path.as_ref()) {
        *counts.entry(path.clone()).or_insert(0) += 1;
    }
    counts
}

/// The batch number of the next send: one past the highest batch any note was
/// sent in (1 for the first).
pub fn next_batch(notes: &[Note]) -> u32 {
    notes
        .iter()
        .filter_map(|n| match n.status {
            Status::Sent { batch } => Some(batch),
            _ => None,
        })
        .max()
        .map_or(1, |b| b + 1)
}

/// Mark the sendable notes `ids` as sent in `batch`; the others are untouched.
pub fn mark_sent(notes: &mut [Note], ids: &[String], batch: u32) {
    let mut order = notes.iter().map(|n| n.updated).max().unwrap_or(0);
    for note in notes.iter_mut().filter(|n| ids.contains(&n.id)) {
        if matches!(note.status, Status::Draft | Status::Reopened) {
            order += 1;
            note.status = Status::Sent { batch };
            note.updated = order;
        }
    }
}

/// The reviewer accepts a note's outcome: any note that is not Resolved
/// becomes Resolved. False when there is no such note or it already is.
pub fn resolve(notes: &mut [Note], id: &str) -> bool {
    let order = notes.iter().map(|n| n.updated).max().unwrap_or(0) + 1;
    match notes
        .iter_mut()
        .find(|n| n.id == id && n.status != Status::Resolved)
    {
        Some(note) => {
            note.status = Status::Resolved;
            note.updated = order;
            true
        }
        None => false,
    }
}

/// Reopen a Sent or Resolved note with a `follow_up` for the agent. False
/// (and nothing changes) for another status, an empty follow-up or no note.
pub fn reopen(notes: &mut [Note], id: &str, follow_up: &str) -> bool {
    let follow_up = follow_up.trim();
    let order = notes.iter().map(|n| n.updated).max().unwrap_or(0) + 1;
    match notes
        .iter_mut()
        .find(|n| n.id == id && matches!(n.status, Status::Sent { .. } | Status::Resolved))
    {
        Some(note) if !follow_up.is_empty() => {
            note.status = Status::Reopened;
            note.follow_up = Some(follow_up.to_string());
            note.updated = order;
            true
        }
        _ => false,
    }
}

/// Find the notes of one file again in its `new_text`. Only Modified-side
/// notes with lines that are not Resolved move; a note whose anchor is gone
/// becomes Outdated (remembering what it was) and is kept, and an Outdated
/// note whose anchor is found again goes back to what it was (a Draft if that
/// was not remembered). The exact anchor text is
/// searched first; among several matches the nearest to the old line wins and
/// the surrounding context breaks ties.
pub fn relocate(notes: &mut [Note], new_text: &str) {
    let file: Vec<&str> = new_text.lines().collect();
    for note in notes.iter_mut() {
        let Some(range) = note.lines else { continue };
        if note.side != Side::Modified || note.status == Status::Resolved {
            continue;
        }
        match find(&file, &note.anchor, range.start) {
            Some(start) => {
                if let Status::Outdated { was } = note.status {
                    note.status = match was {
                        Some(Resting::Sent { batch }) => Status::Sent { batch },
                        Some(Resting::Reopened) => Status::Reopened,
                        Some(Resting::Draft) | None => Status::Draft,
                    };
                }
                let new = placed(range, &note.anchor, start);
                if new != range {
                    note.lines = Some(new);
                    note.anchor = Anchor::capture(new_text, new);
                } else {
                    note.anchor = Anchor::capture(new_text, range);
                }
            }
            None if note.status.is_outdated() => {}
            None => note.status = Status::outdated_from(note.status),
        }
    }
}

/// The range `old` has once its anchored lines are found at the 0-based
/// index `start`.
fn placed(old: LineRange, anchor: &Anchor, start: usize) -> LineRange {
    let len = (old.end - old.start).max(anchor.lines.len().max(1) as u32 - 1);
    LineRange {
        start: start as u32 + 1,
        end: start as u32 + 1 + len,
    }
}

/// Where the lines `anchor` captured at `old` are in `new_text` now, found
/// as [`relocate`] finds them; `None` when they are gone.
pub fn locate(new_text: &str, anchor: &Anchor, old: LineRange) -> Option<LineRange> {
    let file: Vec<&str> = new_text.lines().collect();
    find(&file, anchor, old.start).map(|start| placed(old, anchor, start))
}

/// The 0-based index where `anchor.lines` best matches `file`.
fn find(file: &[&str], anchor: &Anchor, old_start: u32) -> Option<usize> {
    let n = anchor.lines.len();
    if n == 0 || n > file.len() {
        return None;
    }
    let same = |a: &str, b: &String| a == b;
    (0..=file.len() - n)
        .filter(|&i| {
            file[i..i + n]
                .iter()
                .zip(&anchor.lines)
                .all(|(a, b)| same(a, b))
        })
        .min_by_key(|&i| {
            let distance = (i as i64 + 1 - i64::from(old_start)).unsigned_abs();
            let before = &file[i.saturating_sub(anchor.before.len())..i];
            let after = &file[i + n..(i + n + anchor.after.len()).min(file.len())];
            // Context lines that agree, counted outward from the anchored lines.
            let hits = before
                .iter()
                .rev()
                .zip(anchor.before.iter().rev())
                .filter(|(a, b)| same(a, b))
                .count()
                + after
                    .iter()
                    .zip(&anchor.after)
                    .filter(|(a, b)| same(a, b))
                    .count();
            (distance, std::cmp::Reverse(hits), i)
        })
}

/// The theme palette colours a kind can have, by name (the app maps each to
/// its theme token).
pub const KIND_COLORS: [&str; 6] = ["danger", "warning", "accent", "info", "success", "muted"];

/// The colours of the four default kinds, in order.
const DEFAULT_COLORS: [&str; 4] = ["danger", "accent", "info", "muted"];

/// What a note can be about, set up in Settings (`reviewNoteKinds`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteKind {
    pub name: String,
    /// One of [`KIND_COLORS`].
    pub color: String,
}

/// Why a change to the kinds was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KindError {
    /// The name is empty once trimmed.
    Empty,
    /// Another kind has that name.
    Duplicate,
    /// At least one kind must remain.
    Last,
    /// No kind at that position.
    Missing,
}

/// The default kinds, named `names` (Problem, Suggestion, Question, Nit; the
/// app passes them in the interface language).
pub fn default_kinds(names: [&str; 4]) -> Vec<NoteKind> {
    names
        .iter()
        .zip(DEFAULT_COLORS)
        .map(|(name, color)| NoteKind {
            name: name.to_string(),
            color: color.to_string(),
        })
        .collect()
}

/// `kinds` with names trimmed, empty and repeated names (any letter case)
/// dropped, and an unknown colour replaced by the palette's next one; the
/// `defaults` when nothing is left.
pub fn normalize_kinds(kinds: Vec<NoteKind>, defaults: &[NoteKind]) -> Vec<NoteKind> {
    let mut out: Vec<NoteKind> = Vec::new();
    for kind in kinds {
        let name = kind.name.trim().to_string();
        if name.is_empty() || out.iter().any(|k| k.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let color = if KIND_COLORS.contains(&kind.color.as_str()) {
            kind.color
        } else {
            KIND_COLORS[out.len() % KIND_COLORS.len()].to_string()
        };
        out.push(NoteKind { name, color });
    }
    if out.is_empty() {
        defaults.to_vec()
    } else {
        out
    }
}

/// The kinds in a settings value: the `defaults` for a missing or invalid one.
pub fn parse_kinds(value: Option<&serde_json::Value>, defaults: &[NoteKind]) -> Vec<NoteKind> {
    let kinds = value
        .and_then(|v| serde_json::from_value::<Vec<NoteKind>>(v.clone()).ok())
        .unwrap_or_default();
    normalize_kinds(kinds, defaults)
}

/// The settings value for `kinds`.
pub fn kinds_to_value(kinds: &[NoteKind]) -> serde_json::Value {
    serde_json::to_value(kinds).unwrap_or_default()
}

/// Add a kind at the end.
pub fn add_kind(kinds: &mut Vec<NoteKind>, name: &str, color: &str) -> Result<(), KindError> {
    let name = checked_name(kinds, name, None)?;
    kinds.push(NoteKind {
        name,
        color: color.to_string(),
    });
    Ok(())
}

/// Rename the kind at `at`; notes written before keep the old name.
pub fn rename_kind(kinds: &mut [NoteKind], at: usize, name: &str) -> Result<(), KindError> {
    let name = checked_name(kinds, name, Some(at))?;
    kinds.get_mut(at).ok_or(KindError::Missing)?.name = name;
    Ok(())
}

/// Give the kind at `at` another palette colour.
pub fn recolor_kind(kinds: &mut [NoteKind], at: usize, color: &str) -> Result<(), KindError> {
    kinds.get_mut(at).ok_or(KindError::Missing)?.color = color.to_string();
    Ok(())
}

/// Remove the kind at `at`, unless it is the last one.
pub fn remove_kind(kinds: &mut Vec<NoteKind>, at: usize) -> Result<(), KindError> {
    if at >= kinds.len() {
        return Err(KindError::Missing);
    }
    if kinds.len() == 1 {
        return Err(KindError::Last);
    }
    kinds.remove(at);
    Ok(())
}

fn checked_name(kinds: &[NoteKind], name: &str, own: Option<usize>) -> Result<String, KindError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(KindError::Empty);
    }
    let taken = kinds
        .iter()
        .enumerate()
        .any(|(i, k)| Some(i) != own && k.name.eq_ignore_ascii_case(name));
    if taken {
        return Err(KindError::Duplicate);
    }
    Ok(name.to_string())
}

/// The prompt for `notes` (only the sendable ones are included), cut at `cap`
/// bytes without splitting a note. `fitted` is how many notes `text` holds.
pub fn prompt(repo: &str, batch: u32, notes: &[Note], cap: usize) -> Prompt {
    let mut text = PROMPT_HEADER
        .replace("{repo}", repo)
        .replace("{batch}", &batch.to_string());
    if text.len() > cap {
        return Prompt {
            text: String::new(),
            fitted: 0,
        };
    }
    let mut fitted = 0;
    for (i, note) in sendable(notes).into_iter().enumerate() {
        let item = item(i + 1, note);
        if text.len() + 2 + item.len() > cap {
            break;
        }
        text.push_str("\n\n");
        text.push_str(&item);
        fitted += 1;
    }
    Prompt { text, fitted }
}

/// Where a note points, as the prompt names it: `path:line`,
/// `path:start-end`, `path`, or `(review)`.
pub fn location(note: &Note) -> String {
    match (&note.path, note.lines) {
        (None, _) => "(review)".to_string(),
        (Some(path), None) => path.clone(),
        (Some(path), Some(r)) if r.start == r.end => format!("{path}:{}", r.start),
        (Some(path), Some(r)) => format!("{path}:{}-{}", r.start, r.end),
    }
}

fn item(number: usize, note: &Note) -> String {
    let mut out = format!("{number}. [{}] {} — ", note.kind, location(note));
    out.push_str(&indent_rest(&note.text));
    if !note.anchor.lines.is_empty() {
        out.push_str("\n   ```");
        for line in note.anchor.lines.iter().take(QUOTE_MAX_LINES) {
            out.push_str("\n   ");
            out.push_str(&clip(line));
        }
        if note.anchor.lines.len() > QUOTE_MAX_LINES {
            out.push_str("\n   …");
        }
        out.push_str("\n   ```");
    }
    if note.status == Status::Reopened
        && let Some(follow_up) = note.follow_up.as_deref().filter(|f| !f.trim().is_empty())
    {
        out.push_str("\n   Follow-up: ");
        out.push_str(&indent_rest(follow_up));
    }
    out
}

/// Continuation lines of a multi-line text, aligned under the item.
fn indent_rest(text: &str) -> String {
    text.trim_end().replace('\n', "\n   ")
}

fn clip(line: &str) -> String {
    if line.chars().count() <= QUOTE_MAX_CHARS {
        return line.to_string();
    }
    let mut s: String = line.chars().take(QUOTE_MAX_CHARS - 1).collect();
    s.push('…');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, path: Option<&str>, lines: Option<(u32, u32)>, text: &str) -> Note {
        Note {
            id: id.into(),
            path: path.map(str::to_string),
            side: Side::Modified,
            lines: lines.map(|(start, end)| LineRange { start, end }),
            kind: "Problem".into(),
            text: text.into(),
            anchor: Anchor::default(),
            status: Status::Draft,
            follow_up: None,
            created: 0,
            updated: 0,
        }
    }

    const FILE: &str = "a\nb\nc\nd\ne\nf\ng\nh\n";

    fn on(file: &str, start: u32, end: u32) -> Note {
        let mut n = note("n", Some("f.rs"), Some((start, end)), "t");
        n.anchor = Anchor::capture(file, LineRange { start, end });
        n
    }

    #[test]
    fn anchor_keeps_lines_and_two_context_lines_each_side() {
        let a = Anchor::capture(FILE, LineRange { start: 4, end: 5 });
        assert_eq!(a.lines, ["d", "e"]);
        assert_eq!(a.before, ["b", "c"]);
        assert_eq!(a.after, ["f", "g"]);
        let a = Anchor::capture(FILE, LineRange { start: 1, end: 1 });
        assert_eq!(a.before, Vec::<String>::new());
        assert_eq!(a.after, ["b", "c"]);
        let a = Anchor::capture(FILE, LineRange { start: 8, end: 8 });
        assert_eq!(a.after, Vec::<String>::new());
    }

    #[test]
    fn relocate_unchanged_file_changes_nothing() {
        let mut notes = [on(FILE, 4, 5)];
        let before = notes.clone();
        relocate(&mut notes, FILE);
        assert_eq!(notes[0], before[0]);
    }

    #[test]
    fn relocate_follows_lines_shifted_down_and_up() {
        let mut notes = [on(FILE, 4, 5)];
        relocate(&mut notes, &format!("x\ny\n{FILE}"));
        assert_eq!(notes[0].lines, Some(LineRange { start: 6, end: 7 }));
        assert_eq!(notes[0].status, Status::Draft);
        relocate(&mut notes, "c\nd\ne\nf\ng\n");
        assert_eq!(notes[0].lines, Some(LineRange { start: 2, end: 3 }));
        assert_eq!(notes[0].anchor.before, ["c"]);
    }

    #[test]
    fn locate_finds_captured_lines_where_they_moved_or_nowhere() {
        let old = LineRange { start: 4, end: 5 };
        let anchor = Anchor::capture(FILE, old);
        assert_eq!(locate(FILE, &anchor, old), Some(old));
        assert_eq!(
            locate(&format!("x\ny\n{FILE}"), &anchor, old),
            Some(LineRange { start: 6, end: 7 })
        );
        assert_eq!(locate("nothing alike\n", &anchor, old), None);
        assert_eq!(locate("", &anchor, old), None);
    }

    #[test]
    fn relocate_picks_the_nearest_duplicate() {
        let mut n = note("n", Some("f.rs"), Some((8, 8)), "t");
        n.anchor.lines = vec!["x".into()];
        let mut notes = [n];
        // `x` at 1, 2, 5 and 9: the old line was 8, so 9 is the nearest.
        relocate(&mut notes, "x\nx\nm\nn\nx\nq\nq\nq\nx\n");
        assert_eq!(notes[0].lines, Some(LineRange { start: 9, end: 9 }));
        assert_eq!(notes[0].status, Status::Draft);
    }

    #[test]
    fn relocate_uses_context_to_break_a_distance_tie() {
        let mut n = note("n", Some("f.rs"), Some((4, 4)), "t");
        n.anchor = Anchor {
            lines: vec!["z".into()],
            before: vec!["p".into(), "q".into()],
            after: vec!["r".into(), "s".into()],
        };
        // `z` at 2 and at 6 are both two lines from 4; only the second has
        // the context.
        let mut notes = [n.clone()];
        relocate(&mut notes, "k\nz\nk\nk\nk\nz\nr\ns\n");
        assert_eq!(notes[0].lines.unwrap().start, 6);
        // Without context on either, the earlier one.
        let mut notes = [n];
        relocate(&mut notes, "k\nz\nk\nk\nk\nz\nk\n");
        assert_eq!(notes[0].lines.unwrap().start, 2);
    }

    #[test]
    fn relocate_marks_a_note_whose_anchor_is_gone_outdated_and_keeps_it() {
        let mut notes = [on(FILE, 4, 5)];
        relocate(&mut notes, "totally\ndifferent\n");
        assert_eq!(notes[0].status, Status::outdated_from(Status::Draft));
        assert_eq!(notes[0].lines, Some(LineRange { start: 4, end: 5 }));
        assert_eq!(notes[0].text, "t");
    }

    #[test]
    fn relocate_brings_an_outdated_note_back_with_the_status_it_had() {
        for was in [Status::Draft, Status::Sent { batch: 2 }, Status::Reopened] {
            let mut n = on(FILE, 4, 5);
            n.status = was;
            let mut notes = [n];
            relocate(&mut notes, "totally\ndifferent\n");
            assert_eq!(notes[0].status, Status::outdated_from(was));
            // Still gone: stays outdated, remembering what it was.
            relocate(&mut notes, "still\nnothing\n");
            assert_eq!(notes[0].status, Status::outdated_from(was));
            // The anchor is back, lower down: it moves and returns to `was`.
            relocate(&mut notes, &format!("x\ny\n{FILE}"));
            assert_eq!(notes[0].status, was);
            assert_eq!(notes[0].lines, Some(LineRange { start: 6, end: 7 }));
        }
    }

    #[test]
    fn an_outdated_note_from_before_the_status_was_remembered_comes_back_a_draft() {
        let mut n = on(FILE, 4, 5);
        n.status = Status::Outdated { was: None };
        let mut notes = [n];
        relocate(&mut notes, FILE);
        assert_eq!(notes[0].status, Status::Draft);
    }

    #[test]
    fn stored_notes_keep_reading_and_remember_the_old_status() {
        // Written before the old status was remembered.
        let old = serde_json::json!("outdated");
        assert_eq!(
            serde_json::from_value::<Status>(old).unwrap(),
            Status::Outdated { was: None }
        );
        for s in [
            Status::Draft,
            Status::Sent { batch: 3 },
            Status::Resolved,
            Status::Reopened,
            Status::Outdated { was: None },
            Status::outdated_from(Status::Sent { batch: 3 }),
        ] {
            let back: Status = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
            assert_eq!(back, s);
        }
        assert_eq!(
            serde_json::to_string(&Status::Outdated { was: None }).unwrap(),
            "\"outdated\"",
            "the shape stored before stays the same"
        );
    }

    #[test]
    fn relocate_leaves_file_review_original_and_closed_notes_alone() {
        let mut file_note = note("f", Some("f.rs"), None, "file");
        let mut review_note = note("r", None, None, "review");
        let mut original = on(FILE, 4, 4);
        original.side = Side::Original;
        let mut resolved = on(FILE, 4, 4);
        resolved.status = Status::Resolved;
        let mut notes = [
            file_note.clone(),
            review_note.clone(),
            original.clone(),
            resolved.clone(),
        ];
        relocate(&mut notes, "nothing\nhere\n");
        file_note.updated = 0;
        review_note.updated = 0;
        assert_eq!(notes, [file_note, review_note, original, resolved]);
    }

    fn sent_notes() -> Vec<Note> {
        let mut a = on(FILE, 4, 4);
        a.id = "a".into();
        a.text = "Why d?".into();
        let mut b = on(FILE, 4, 6);
        b.id = "b".into();
        b.kind = "Nit".into();
        b.text = "rename".into();
        let mut c = note("c", Some("g.rs"), None, "whole file");
        c.kind = "Question".into();
        let mut d = note("d", None, None, "overall");
        d.kind = "Suggestion".into();
        let mut e = on(FILE, 1, 1);
        e.id = "e".into();
        e.status = Status::Resolved;
        let mut f = on(FILE, 2, 2);
        f.id = "f".into();
        f.status = Status::Sent { batch: 1 };
        let mut g = on(FILE, 3, 3);
        g.id = "g".into();
        g.status = Status::Reopened;
        g.follow_up = Some("still wrong".into());
        vec![a, b, c, d, e, f, g]
    }

    #[test]
    fn sendable_is_draft_and_reopened_only() {
        let notes = sent_notes();
        let ids: Vec<&str> = sendable(&notes).iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "d", "g"]);
    }

    fn with_status(id: &str, status: Status) -> Note {
        let mut n = note(id, Some("f.rs"), Some((1, 1)), "t");
        n.status = status;
        n
    }

    #[test]
    fn the_next_batch_is_one_past_the_highest_sent() {
        assert_eq!(next_batch(&[]), 1);
        let notes = [
            with_status("a", Status::Sent { batch: 2 }),
            with_status("b", Status::Sent { batch: 5 }),
            with_status("c", Status::Draft),
        ];
        assert_eq!(next_batch(&notes), 6);
    }

    #[test]
    fn mark_sent_touches_only_the_named_sendable_notes() {
        let mut notes = [
            with_status("a", Status::Draft),
            with_status("b", Status::Reopened),
            with_status("c", Status::Draft),
            with_status("d", Status::Resolved),
        ];
        mark_sent(&mut notes, &["a".into(), "b".into(), "d".into()], 3);
        assert_eq!(notes[0].status, Status::Sent { batch: 3 });
        assert_eq!(notes[1].status, Status::Sent { batch: 3 });
        assert_eq!(notes[2].status, Status::Draft, "not named: stays a draft");
        assert_eq!(
            notes[3].status,
            Status::Resolved,
            "closed notes are not sent"
        );
        assert!(sendable(&notes).iter().all(|n| n.id == "c"));
    }

    #[test]
    fn resolve_and_reopen_follow_the_lifecycle() {
        let mut notes = [
            with_status("s", Status::Sent { batch: 1 }),
            with_status("o", Status::outdated_from(Status::Draft)),
            with_status("r", Status::Resolved),
        ];
        assert!(resolve(&mut notes, "s"));
        assert!(resolve(&mut notes, "o"), "an outdated note can be resolved");
        assert!(!resolve(&mut notes, "r"), "already resolved");
        assert!(!resolve(&mut notes, "nope"));
        assert_eq!(notes[0].status, Status::Resolved);
        assert!(reopen(&mut notes, "s", "still wrong on line 3"));
        assert_eq!(notes[0].status, Status::Reopened);
        assert_eq!(notes[0].follow_up.as_deref(), Some("still wrong on line 3"));
        assert!(
            !reopen(&mut notes, "s", "again"),
            "reopened is not sent yet"
        );
        let mut outdated = [with_status("o", Status::outdated_from(Status::Draft))];
        assert!(
            !reopen(&mut outdated, "o", "x"),
            "only sent or resolved reopen"
        );
        let mut draft = [with_status("d", Status::Draft)];
        assert!(!reopen(&mut draft, "d", "x"));
        let mut sent = [with_status("s", Status::Sent { batch: 1 })];
        assert!(!reopen(&mut sent, "s", "   "), "a follow-up is required");
        assert_eq!(sent[0].status, Status::Sent { batch: 1 });
    }

    #[test]
    fn a_reopened_note_goes_in_the_next_prompt_with_its_follow_up() {
        let mut notes = [with_status("a", Status::Sent { batch: 1 })];
        notes[0].kind = "Problem".into();
        notes[0].text = "handle None".into();
        assert!(reopen(&mut notes, "a", "you missed the early return"));
        let p = prompt("repo", 2, &notes, PROMPT_CAP);
        assert_eq!(p.fitted, 1);
        assert!(p.text.contains("(batch 2)"));
        assert!(p.text.contains("1. [Problem] f.rs:1 — handle None"));
        assert!(p.text.contains("Follow-up: you missed the early return"));
    }

    #[test]
    fn prompt_numbers_notes_and_names_each_location() {
        let notes = sent_notes();
        let p = prompt("my-repo", 2, &notes, usize::MAX);
        assert_eq!(p.fitted, 5);
        let t = &p.text;
        assert!(t.starts_with("Code review notes for the repository \"my-repo\" (batch 2)."));
        assert!(t.contains("which note numbers you resolved"));
        assert!(t.contains("1. [Problem] f.rs:4 — Why d?"), "{t}");
        assert!(t.contains("2. [Nit] f.rs:4-6 — rename"), "{t}");
        assert!(t.contains("3. [Question] g.rs — whole file"), "{t}");
        assert!(t.contains("4. [Suggestion] (review) — overall"), "{t}");
        assert!(t.contains("5. [Problem] f.rs:3 — t"), "{t}");
        assert!(!t.contains("6."), "{t}");
    }

    #[test]
    fn prompt_quotes_anchored_code_capped_and_includes_follow_ups() {
        let mut notes = sent_notes();
        let t = prompt("r", 1, &notes, usize::MAX).text;
        assert!(t.contains("   ```\n   d\n   e\n   f\n   ```"), "{t}");
        assert!(t.contains("Follow-up: still wrong"), "{t}");
        assert_eq!(t.matches("Follow-up:").count(), 1);
        let long = "x".repeat(300);
        let many = (0..20)
            .map(|i| format!("l{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        notes[0].anchor.lines = vec![long];
        notes[1].anchor.lines = many.lines().map(str::to_string).collect();
        let t = prompt("r", 1, &notes, usize::MAX).text;
        assert!(!t.contains(&"x".repeat(QUOTE_MAX_CHARS + 1)));
        assert!(t.contains("l7") && !t.contains("l8\n"), "{t}");
        assert!(t.contains("…"));
    }

    #[test]
    fn prompt_cap_reports_how_many_notes_fit_and_splits_none() {
        let notes = sent_notes();
        let full = prompt("r", 1, &notes, usize::MAX);
        let two = prompt("r", 1, &notes, 400);
        assert!(two.fitted > 0 && two.fitted < 5, "{}", two.fitted);
        assert!(two.text.len() <= 400);
        assert!(full.text.starts_with(&two.text.trim_end()[..40]));
        assert!(two.text.contains(&format!("{}. [", two.fitted)));
        assert!(!two.text.contains(&format!("{}. [", two.fitted + 1)));
        let none = prompt("r", 1, &notes, 10);
        assert_eq!(none.fitted, 0);
        assert!(none.text.len() <= 10, "the header obeys the cap too");
        let bare = prompt("r", 1, &[], 10);
        assert_eq!((bare.fitted, bare.text.as_str()), (0, ""));
        let empty = prompt("r", 1, &[], usize::MAX);
        assert_eq!(empty.fitted, 0);
    }

    #[test]
    fn repo_key_of_bytes_matches_the_text_key_for_utf8() {
        assert_eq!(repo_key_bytes(b"/some/repo"), repo_key("/some/repo"));
        assert_ne!(repo_key_bytes(&[b'/', 0xFF]), repo_key_bytes(&[b'/', 0xFE]));
    }

    #[test]
    fn counts_per_status_and_file() {
        let notes = sent_notes();
        let s = status_counts(&notes);
        assert_eq!(
            s,
            StatusCounts {
                draft: 4,
                sent: 1,
                resolved: 1,
                reopened: 1,
                outdated: 0
            }
        );
        let f = file_counts(&notes);
        assert_eq!(f.get("f.rs"), Some(&5));
        assert_eq!(f.get("g.rs"), Some(&1));
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn json_round_trips_with_a_version() {
        let mut notes = sent_notes();
        notes[0].created = 3;
        let json = to_json(&notes);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["version"], DOCUMENT_VERSION);
        assert_eq!(parse(&json).unwrap(), notes);
        assert!(json.contains("\"sent\""));
    }

    #[test]
    fn parse_rejects_newer_versions_and_garbage() {
        assert!(parse("not json").is_err());
        assert!(parse("{\"version\":99,\"notes\":[]}").is_err());
        assert!(parse("{\"notes\":[]}").is_err());
        assert_eq!(parse("{\"version\":1,\"notes\":[]}").unwrap(), vec![]);
    }

    const PATCH: &str = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,4 @@\n a\n-b\n+c\n+d\n e\n@@ -9 +10 @@\n-x\n+y\n\\ No newline at end of file\n";

    /// CR-39: an anchor comes from what the diff showed, not from the file as
    /// it is now.
    #[test]
    fn a_patch_gives_the_lines_each_side_showed_and_anchors_from_them() {
        let modified = patch_side(PATCH, Side::Modified);
        let original = patch_side(PATCH, Side::Original);
        let text = |m: &BTreeMap<u32, String>| m.values().cloned().collect::<Vec<_>>();
        assert_eq!(text(&modified), ["a", "c", "d", "e", "y"]);
        assert_eq!(text(&original), ["a", "b", "e", "x"]);
        assert_eq!(
            modified.keys().copied().collect::<Vec<_>>(),
            [1, 2, 3, 4, 10]
        );
        assert_eq!(original.keys().copied().collect::<Vec<_>>(), [1, 2, 3, 9]);

        let on = Anchor::capture_from(&modified, LineRange { start: 2, end: 3 });
        assert_eq!(on.lines, ["c", "d"]);
        assert_eq!(on.before, ["a"]);
        assert_eq!(on.after, ["e"]);
        let on = Anchor::capture_from(&original, LineRange { start: 2, end: 2 });
        assert_eq!(
            (on.lines, on.before, on.after),
            (
                vec!["b".to_string()],
                vec!["a".to_string()],
                vec!["e".to_string()]
            )
        );
        // The context stops at a gap: line 5..9 of the work tree weren't shown.
        let on = Anchor::capture_from(&modified, LineRange { start: 10, end: 10 });
        assert_eq!(
            (on.lines, on.before, on.after),
            (vec!["y".to_string()], vec![], vec![])
        );
        // Same anchors as the whole text gives, where it is all known.
        let whole = "a\nc\nd\ne\n";
        let all: BTreeMap<u32, String> = whole
            .lines()
            .enumerate()
            .map(|(i, l)| (i as u32 + 1, l.to_string()))
            .collect();
        let range = LineRange { start: 2, end: 3 };
        assert_eq!(
            Anchor::capture(whole, range),
            Anchor::capture_from(&all, range)
        );
    }

    #[test]
    fn order_is_monotonic_and_repo_key_stable() {
        assert_eq!(next_order(&[]), 1);
        let mut n = note("a", None, None, "x");
        n.created = 7;
        assert_eq!(next_order(&[n]), 8);
        assert_eq!(repo_key("/a/b"), repo_key("/a/b"));
        assert_ne!(repo_key("/a/b"), repo_key("/a/c"));
        assert_eq!(repo_key("/a/b").len(), 16);
        assert!(repo_key("/a/b").chars().all(|c| c.is_ascii_hexdigit()));
    }

    fn defaults() -> Vec<NoteKind> {
        default_kinds(["Problem", "Suggestion", "Question", "Nit"])
    }

    fn kind(name: &str, color: &str) -> NoteKind {
        NoteKind {
            name: name.into(),
            color: color.into(),
        }
    }

    #[test]
    fn default_kinds_are_four_with_palette_colours() {
        let kinds = defaults();
        let names: Vec<_> = kinds.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(names, ["Problem", "Suggestion", "Question", "Nit"]);
        assert!(
            kinds
                .iter()
                .all(|k| KIND_COLORS.contains(&k.color.as_str()))
        );
    }

    #[test]
    fn missing_or_invalid_kinds_read_as_the_defaults() {
        assert_eq!(parse_kinds(None, &defaults()), defaults());
        for odd in [
            serde_json::json!("x"),
            serde_json::json!({"a": 1}),
            serde_json::json!([1, 2]),
            serde_json::json!([]),
            serde_json::json!([{"name": "  ", "color": "info"}]),
        ] {
            assert_eq!(parse_kinds(Some(&odd), &defaults()), defaults(), "{odd}");
        }
    }

    #[test]
    fn kinds_are_trimmed_unique_and_keep_a_valid_colour() {
        let value = serde_json::json!([
            {"name": "  Bug ", "color": "danger"},
            {"name": "bug", "color": "info"},
            {"name": "", "color": "info"},
            {"name": "Idea", "color": "no-such-colour"}
        ]);
        let kinds = parse_kinds(Some(&value), &defaults());
        assert_eq!(kinds.len(), 2);
        assert_eq!(kinds[0], kind("Bug", "danger"));
        assert_eq!(kinds[1].name, "Idea");
        assert!(KIND_COLORS.contains(&kinds[1].color.as_str()));
        let again = parse_kinds(Some(&kinds_to_value(&kinds)), &defaults());
        assert_eq!(again, kinds);
    }

    #[test]
    fn kinds_can_be_added_renamed_recoloured_and_removed() {
        let mut kinds = defaults();
        add_kind(&mut kinds, " Perf ", "warning").unwrap();
        assert_eq!(kinds[4], kind("Perf", "warning"));
        assert_eq!(
            add_kind(&mut kinds, "perf", "info"),
            Err(KindError::Duplicate)
        );
        assert_eq!(add_kind(&mut kinds, "  ", "info"), Err(KindError::Empty));
        rename_kind(&mut kinds, 4, "Speed").unwrap();
        assert_eq!(rename_kind(&mut kinds, 4, "nit"), Err(KindError::Duplicate));
        rename_kind(&mut kinds, 4, "SPEED").unwrap();
        assert_eq!(kinds[4].name, "SPEED");
        recolor_kind(&mut kinds, 4, "success").unwrap();
        assert_eq!(kinds[4].color, "success");
        remove_kind(&mut kinds, 4).unwrap();
        assert_eq!(kinds, defaults());
        assert_eq!(remove_kind(&mut kinds, 9), Err(KindError::Missing));
    }

    #[test]
    fn the_last_kind_cannot_be_removed() {
        let mut kinds = vec![kind("Only", "info")];
        assert_eq!(remove_kind(&mut kinds, 0), Err(KindError::Last));
        assert_eq!(kinds.len(), 1);
    }
}
