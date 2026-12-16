//! The review notes of one repository as a model every diff, list and rail
//! showing that repository shares (one entity per root), and the note kinds
//! from Settings (`reviewNoteKinds`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gentle_core::review_notes::{
    self, Anchor, LineRange, Note, NoteKind, Side, Status, default_kinds, parse_kinds,
};
use gpui_kit::*;

use super::notes_store;
use crate::shared::{data_dir, language, themes};

/// The `reviewNoteKinds` key of the app's `settings.json`.
pub const KINDS_KEY: &str = "reviewNoteKinds";

/// The kinds the user set up, once read; `None` follows the defaults (in the
/// interface language).
#[derive(Default)]
struct Kinds(Option<Vec<NoteKind>>, bool);
impl Global for Kinds {}

/// The default kinds in the interface language.
fn default_kinds_in(cx: &App) -> Vec<NoteKind> {
    default_kinds([
        &language::text(cx, "review_notes.kind.problem"),
        &language::text(cx, "review_notes.kind.suggestion"),
        &language::text(cx, "review_notes.kind.question"),
        &language::text(cx, "review_notes.kind.nit"),
    ])
}

/// The kinds saved in the settings file at `path`; `None` when there are none
/// (missing, invalid or empty), which follows the defaults.
fn saved_kinds(path: &Path) -> Option<Vec<NoteKind>> {
    themes::read_key(path, KINDS_KEY)
        .map(|value| parse_kinds(Some(&value), &[]))
        .filter(|kinds| !kinds.is_empty())
}

/// The kinds a note can have: the saved ones, else the defaults.
pub fn kinds(cx: &mut App) -> Vec<NoteKind> {
    if !cx.has_global::<Kinds>() || !cx.global::<Kinds>().1 {
        let saved = themes::store_path().and_then(|path| saved_kinds(&path));
        cx.set_global(Kinds(saved, true));
    }
    cx.global::<Kinds>()
        .0
        .clone()
        .unwrap_or_else(|| default_kinds_in(cx))
}

/// Whether the kinds follow the defaults (the user set none), so they change
/// with the interface language.
pub fn follows_default_kinds(cx: &mut App) -> bool {
    kinds(cx);
    cx.global::<Kinds>().0.is_none()
}

/// Use `kinds` from now on and keep them in `settings` (when there is one).
/// A write that fails leaves the kinds as they were, so the change can be
/// tried again.
pub fn set_kinds(
    kinds: Vec<NoteKind>,
    settings: Option<&Path>,
    cx: &mut App,
) -> std::io::Result<()> {
    if let Some(path) = settings {
        themes::write_key(path, KINDS_KEY, review_notes::kinds_to_value(&kinds))?;
    }
    cx.set_global(Kinds(Some(kinds), true));
    Ok(())
}

/// What a new note says about where it is.
pub struct NewNote {
    pub path: Option<String>,
    pub side: Side,
    pub lines: Option<LineRange>,
    pub kind: String,
    pub text: String,
    /// The file's text on `side`, to anchor the lines to.
    pub source: Option<String>,
}

/// What a send carries: the prompt and the notes in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composed {
    pub text: String,
    /// The notes `text` holds, in order (the first that fit the cap).
    pub ids: Vec<String>,
    /// How many notes were waiting to be sent.
    pub total: usize,
    pub batch: u32,
}

pub struct ReviewNotes {
    root: PathBuf,
    /// The app's folder the notes are kept in; `None` keeps them in memory.
    dir: Option<PathBuf>,
    notes: Vec<Note>,
    /// The highest batch this session sent, so a batch number is never reused
    /// even when every sent note was resolved or deleted since.
    batch_floor: u32,
    /// Why the last save failed; cleared by the next one that works.
    save_error: Option<String>,
    /// The newest `created` ever given out here, so a deleted note's id is
    /// never given again (an editor may still hold it).
    last_order: u64,
}

/// The models alive, by repository root.
#[derive(Default)]
struct Registry(HashMap<PathBuf, WeakEntity<ReviewNotes>>);
impl Global for Registry {}

impl ReviewNotes {
    /// The model of the repository at `root`, kept in the app's data dir.
    pub fn for_root(root: &Path, cx: &mut App) -> Entity<Self> {
        Self::for_root_in(root, data_dir::app(), cx)
    }

    /// [`Self::for_root`] keeping the notes in `dir`.
    pub fn for_root_in(root: &Path, dir: Option<PathBuf>, cx: &mut App) -> Entity<Self> {
        // One model per repository, however its path is spelled.
        let root = &root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        if let Some(found) = cx
            .try_global::<Registry>()
            .and_then(|r| r.0.get(root))
            .and_then(WeakEntity::upgrade)
        {
            return found;
        }
        let notes = dir
            .as_deref()
            .map_or_else(Vec::new, |dir| notes_store::load_in(dir, root));
        let last_order = notes.iter().map(|n| n.created).max().unwrap_or(0);
        let model = cx.new(|_| Self {
            root: root.to_path_buf(),
            dir,
            notes,
            batch_floor: 0,
            save_error: None,
            last_order,
        });
        if !cx.has_global::<Registry>() {
            cx.set_global(Registry::default());
        }
        cx.global_mut::<Registry>()
            .0
            .insert(root.to_path_buf(), model.downgrade());
        model
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// The repository's top level.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Why the notes could not be saved, until a save works again.
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    /// The notes waiting to be sent (Draft and Reopened).
    pub fn sendable_count(&self) -> usize {
        review_notes::sendable(&self.notes).len()
    }

    /// Notes whose lines moved out of the file: listed for the reviewer to
    /// resolve or delete.
    pub fn outdated<'a>(&'a self, path: Option<&'a str>) -> impl Iterator<Item = &'a Note> {
        self.notes.iter().filter(move |n| {
            n.status.is_outdated() && path.is_none_or(|p| n.path.as_deref() == Some(p))
        })
    }

    /// The prompt for the waiting notes of repository `repo`, cut at `cap`.
    pub fn compose(&self, repo: &str, cap: usize) -> Composed {
        let batch = review_notes::next_batch(&self.notes).max(self.batch_floor + 1);
        let prompt = review_notes::prompt(repo, batch, &self.notes, cap);
        let waiting = review_notes::sendable(&self.notes);
        Composed {
            text: prompt.text,
            ids: waiting
                .iter()
                .take(prompt.fitted)
                .map(|n| n.id.clone())
                .collect(),
            total: waiting.len(),
            batch,
        }
    }

    /// The notes `ids` went to the agent in `batch`.
    pub fn mark_sent(&mut self, ids: &[String], batch: u32, cx: &mut Context<Self>) {
        review_notes::mark_sent(&mut self.notes, ids, batch);
        self.batch_floor = self.batch_floor.max(batch);
        self.changed(cx);
    }

    pub fn resolve(&mut self, id: &str, cx: &mut Context<Self>) {
        if review_notes::resolve(&mut self.notes, id) {
            self.changed(cx);
        }
    }

    /// Reopen note `id` with a follow-up for the agent.
    pub fn reopen(&mut self, id: &str, follow_up: &str, cx: &mut Context<Self>) {
        if review_notes::reopen(&mut self.notes, id, follow_up) {
            self.changed(cx);
        }
    }

    /// The file `path` now reads `text`: find its notes again; those whose
    /// code is gone become Outdated.
    pub fn relocate_file(&mut self, path: &str, text: &str, cx: &mut Context<Self>) {
        let mut mine: Vec<Note> = self
            .notes
            .iter()
            .filter(|n| n.path.as_deref() == Some(path))
            .cloned()
            .collect();
        let before = mine.clone();
        review_notes::relocate(&mut mine, text);
        if mine == before {
            return;
        }
        let mut moved = mine.into_iter();
        for note in self
            .notes
            .iter_mut()
            .filter(|n| n.path.as_deref() == Some(path))
        {
            if let Some(next) = moved.next() {
                *note = next;
            }
        }
        self.changed(cx);
    }

    /// The notes on lines of the file at `path`.
    pub fn line_notes<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Note> {
        self.notes
            .iter()
            .filter(move |n| n.path.as_deref() == Some(path) && n.lines.is_some())
    }

    /// The notes on the file `path` as a whole.
    pub fn file_notes<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Note> {
        self.notes
            .iter()
            .filter(move |n| n.path.as_deref() == Some(path) && n.lines.is_none())
    }

    /// The notes on the review as a whole.
    pub fn review_notes(&self) -> impl Iterator<Item = &Note> {
        self.notes.iter().filter(|n| n.path.is_none())
    }

    /// All the notes of a file, lines or not.
    pub fn count(&self, path: &str) -> usize {
        self.notes
            .iter()
            .filter(|n| n.path.as_deref() == Some(path))
            .count()
    }

    pub fn add(&mut self, new: NewNote, cx: &mut Context<Self>) -> String {
        let anchor = match (&new.lines, &new.source) {
            (Some(range), Some(text)) => Anchor::capture(text, *range),
            _ => Anchor::default(),
        };
        self.add_anchored(new, anchor, cx)
    }

    /// [`Self::add`] with the anchor already taken (from the text a diff
    /// showed); `new.source` is not used.
    pub fn add_anchored(&mut self, new: NewNote, anchor: Anchor, cx: &mut Context<Self>) -> String {
        let order = review_notes::next_order(&self.notes).max(self.last_order + 1);
        self.last_order = order;
        let id = format!("note-{order}");
        self.notes.push(Note {
            id: id.clone(),
            path: new.path,
            side: new.side,
            lines: new.lines,
            kind: new.kind,
            text: new.text,
            anchor,
            status: Status::Draft,
            follow_up: None,
            created: order,
            updated: order,
        });
        self.changed(cx);
        id
    }

    /// Change a note's kind and text.
    pub fn edit(&mut self, id: &str, kind: String, text: String, cx: &mut Context<Self>) {
        let order = self.notes.iter().map(|n| n.updated).max().unwrap_or(0) + 1;
        if let Some(note) = self.notes.iter_mut().find(|n| n.id == id) {
            note.kind = kind;
            note.text = text;
            note.updated = order;
            self.changed(cx);
        }
    }

    pub fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.notes.len();
        self.notes.retain(|n| n.id != id);
        if self.notes.len() != before {
            self.changed(cx);
        }
    }

    /// Keep the notes; a failure is kept to show, and every later change
    /// tries again with all the notes.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(dir) = &self.dir {
            self.save_error = notes_store::save_in(dir, &self.root, &self.notes)
                .err()
                .map(|err| err.to_string());
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gentle_core::review_notes::{self, LineRange, NoteKind, PROMPT_CAP, Side, Status};
    use gpui_kit::TestAppContext;

    use super::{KINDS_KEY, NewNote, ReviewNotes, notes_store, saved_kinds};
    use crate::shared::themes;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-rn-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[gpui::test]
    fn two_spellings_of_one_repository_share_one_model(cx: &mut TestAppContext) {
        let base = scratch("spellings");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let link = base.join("link");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&repo, &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&repo, &link);
        if linked.is_err() {
            // Windows without the right to make a link: there is no second
            // spelling to share a model between.
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let data = base.join("data");
        let (a, b) = cx.update(|cx| {
            (
                ReviewNotes::for_root_in(&repo, Some(data.clone()), cx),
                ReviewNotes::for_root_in(&link, Some(data.clone()), cx),
            )
        });
        assert_eq!(a.entity_id(), b.entity_id());
        a.update(cx, |m, cx| {
            m.add(
                NewNote {
                    path: None,
                    side: Side::Modified,
                    lines: None,
                    kind: "Problem".into(),
                    text: "shared".into(),
                    source: None,
                },
                cx,
            );
        });
        assert_eq!(b.read_with(cx, |m, _| m.notes().len()), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn model(cx: &mut TestAppContext, name: &str) -> (gpui_kit::Entity<ReviewNotes>, PathBuf) {
        let base = scratch(name);
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let data = base.join("data");
        let model = cx.update(|cx| ReviewNotes::for_root_in(&repo, Some(data), cx));
        (model, base)
    }

    fn add(
        cx: &mut TestAppContext,
        model: &gpui_kit::Entity<ReviewNotes>,
        path: Option<&str>,
        line: Option<u32>,
        text: &str,
        source: Option<&str>,
    ) -> String {
        model.update(cx, |m, cx| {
            m.add(
                NewNote {
                    path: path.map(str::to_string),
                    side: Side::Modified,
                    lines: line.map(|n| LineRange { start: n, end: n }),
                    kind: "Problem".into(),
                    text: text.into(),
                    source: source.map(str::to_string),
                },
                cx,
            )
        })
    }

    fn statuses(cx: &TestAppContext, model: &gpui_kit::Entity<ReviewNotes>) -> Vec<Status> {
        model.read_with(cx, |m, _| m.notes().iter().map(|n| n.status).collect())
    }

    /// S6/S7: the prompt names the repository and batch, numbers the waiting
    /// notes (a reopened one with its follow-up) and quotes their code.
    #[gpui::test]
    fn compose_numbers_the_waiting_notes_and_a_reopened_one_carries_its_follow_up(
        cx: &mut TestAppContext,
    ) {
        let (m, base) = model(cx, "compose");
        let a = add(
            cx,
            &m,
            Some("src/a.rs"),
            Some(2),
            "handle None",
            Some("x\nlet v = f();\ny\n"),
        );
        let b = add(cx, &m, None, None, "split the module", None);
        m.update(cx, |m, cx| m.mark_sent(std::slice::from_ref(&a), 1, cx));
        m.update(cx, |m, cx| m.reopen(&a, "you missed the early return", cx));
        let c = m.read_with(cx, |m, _| m.compose("demo", PROMPT_CAP));
        assert_eq!((c.batch, c.total), (2, 2));
        assert_eq!(c.ids, [a, b]);
        assert_eq!(
            c.text,
            "Code review notes for the repository \"demo\" (batch 2). Please address each \
numbered note below, editing the files directly. When you finish, say which note numbers you resolved.\n\n\
1. [Problem] src/a.rs:2 — handle None\n   ```\n   let v = f();\n   ```\n   Follow-up: you missed the early return\n\n\
2. [Problem] (review) — split the module"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// S6: only Draft and Reopened notes are sent; sending marks exactly the
    /// notes in the prompt, batches increment, and it is saved.
    #[gpui::test]
    fn sending_marks_only_sendable_notes_and_batches_increment(cx: &mut TestAppContext) {
        let (m, base) = model(cx, "send");
        let a = add(cx, &m, Some("a.rs"), Some(1), "one", Some("l\n"));
        let b = add(cx, &m, Some("a.rs"), Some(1), "two", Some("l\n"));
        m.update(cx, |m, cx| m.resolve(&b, cx));
        let first = m.read_with(cx, |m, _| m.compose("r", PROMPT_CAP));
        assert_eq!((first.batch, first.ids.clone()), (1, vec![a.clone()]));
        m.update(cx, |m, cx| m.mark_sent(&first.ids, first.batch, cx));
        assert_eq!(
            statuses(cx, &m),
            [Status::Sent { batch: 1 }, Status::Resolved]
        );
        assert_eq!(m.read_with(cx, |m, _| m.sendable_count()), 0);
        let c = add(cx, &m, None, None, "three", None);
        let second = m.read_with(cx, |m, _| m.compose("r", PROMPT_CAP));
        assert_eq!((second.batch, second.ids.clone()), (2, vec![c]));
        m.update(cx, |m, cx| m.mark_sent(&second.ids, second.batch, cx));
        // Deleting every sent note does not reuse a batch number.
        m.update(cx, |m, cx| {
            m.delete(&a, cx);
            m.delete("note-3", cx);
        });
        assert_eq!(m.read_with(cx, |m, _| m.compose("r", PROMPT_CAP).batch), 3);
        let root = m.read_with(cx, |m, _| m.root().to_path_buf());
        let saved = notes_store::load_in(&base.join("data"), &root);
        assert_eq!(saved.len(), 1, "kept on disk after each change");
        let _ = std::fs::remove_dir_all(base);
    }

    /// S7: when the cap leaves notes out, only the fitted ones are sent and
    /// the rest stay drafts.
    #[gpui::test]
    fn a_cap_sends_the_fitted_notes_and_leaves_the_rest_as_drafts(cx: &mut TestAppContext) {
        let (m, base) = model(cx, "cap");
        for text in ["first note", "second note", "third note"] {
            add(cx, &m, None, None, text, None);
        }
        let one = m.read_with(cx, |m, _| m.compose("r", 10_000));
        assert_eq!((one.ids.len(), one.total), (3, 3));
        // Room for the header and two items only.
        let cap = one.text.len() - "\n\n3. [Problem] (review) — third note".len();
        let c = m.read_with(cx, |m, _| m.compose("r", cap));
        assert_eq!((c.ids.len(), c.total), (2, 3));
        assert!(!c.text.contains("third note"));
        m.update(cx, |m, cx| m.mark_sent(&c.ids, c.batch, cx));
        assert_eq!(
            statuses(cx, &m),
            [
                Status::Sent { batch: 1 },
                Status::Sent { batch: 1 },
                Status::Draft
            ]
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// S8: a reload relocates the file's notes against the new text and
    /// saves; a note whose code is gone is Outdated and listed, never dropped,
    /// and can be resolved or deleted. Other files' notes are untouched.
    #[gpui::test]
    fn reloading_relocates_notes_marks_the_lost_ones_outdated_and_saves(cx: &mut TestAppContext) {
        let (m, base) = model(cx, "relocate");
        let moved = add(
            cx,
            &m,
            Some("a.rs"),
            Some(2),
            "kept",
            Some("x\ntarget\ny\n"),
        );
        let gone = add(
            cx,
            &m,
            Some("a.rs"),
            Some(3),
            "lost",
            Some("x\ntarget\ngone\n"),
        );
        let other = add(cx, &m, Some("b.rs"), Some(1), "other", Some("zzz\n"));
        m.update(cx, |m, cx| {
            m.relocate_file("a.rs", "new\nx\ntarget\ny\n", cx)
        });
        let notes = m.read_with(cx, |m, _| m.notes().to_vec());
        let find = |id: &str| notes.iter().find(|n| n.id == id).unwrap();
        assert_eq!(find(&moved).lines, Some(LineRange { start: 3, end: 3 }));
        assert!(find(&gone).status.is_outdated());
        assert_eq!(
            find(&gone).lines,
            Some(LineRange { start: 3, end: 3 }),
            "old line kept"
        );
        assert_eq!(find(&other).status, Status::Draft);
        assert_eq!(find(&other).lines, Some(LineRange { start: 1, end: 1 }));
        let listed: Vec<String> = m.read_with(cx, |m, _| {
            m.outdated(Some("a.rs")).map(|n| n.id.clone()).collect()
        });
        assert_eq!(listed, std::slice::from_ref(&gone));
        assert_eq!(m.read_with(cx, |m, _| m.outdated(Some("b.rs")).count()), 0);
        let root = m.read_with(cx, |m, _| m.root().to_path_buf());
        assert_eq!(
            notes_store::load_in(&base.join("data"), &root),
            notes,
            "saved"
        );
        m.update(cx, |m, cx| m.resolve(&gone, cx));
        assert_eq!(m.read_with(cx, |m, _| m.outdated(None).count()), 0);
        let _ = std::fs::remove_dir_all(base);
    }

    /// S8: Resolve closes a sent note; Reopen keeps the follow-up and the
    /// note is sendable again.
    #[gpui::test]
    fn resolve_and_reopen_move_a_sent_note_through_its_lifecycle(cx: &mut TestAppContext) {
        let (m, base) = model(cx, "lifecycle");
        let a = add(cx, &m, None, None, "one", None);
        m.update(cx, |m, cx| m.mark_sent(std::slice::from_ref(&a), 1, cx));
        m.update(cx, |m, cx| m.reopen(&a, "   ", cx));
        assert_eq!(
            statuses(cx, &m),
            [Status::Sent { batch: 1 }],
            "a follow-up is needed"
        );
        m.update(cx, |m, cx| m.reopen(&a, "still wrong", cx));
        assert_eq!(statuses(cx, &m), [Status::Reopened]);
        assert_eq!(m.read_with(cx, |m, _| m.sendable_count()), 1);
        m.update(cx, |m, cx| m.resolve(&a, cx));
        assert_eq!(statuses(cx, &m), [Status::Resolved]);
        assert_eq!(m.read_with(cx, |m, _| m.sendable_count()), 0);
        let _ = std::fs::remove_dir_all(base);
    }

    /// Advisory (d): a failed save is visible on the model and the next change
    /// tries again (with every note), clearing it.
    #[gpui::test]
    fn a_failed_save_is_reported_and_the_next_change_retries(cx: &mut TestAppContext) {
        let base = scratch("save-fails");
        // The data dir is under a plain file: no folder can be made there.
        let blocker = base.join("blocker");
        std::fs::write(&blocker, "file").unwrap();
        let data = blocker.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let m = cx.update(|cx| ReviewNotes::for_root_in(&repo, Some(data.clone()), cx));
        assert_eq!(
            m.read_with(cx, |m, _| m.save_error().map(str::to_string)),
            None
        );
        add(cx, &m, None, None, "one", None);
        assert!(
            m.read_with(cx, |m, _| m.save_error().is_some()),
            "the failure shows"
        );
        std::fs::remove_file(&blocker).unwrap();
        add(cx, &m, None, None, "two", None);
        assert_eq!(
            m.read_with(cx, |m, _| m.save_error().map(str::to_string)),
            None
        );
        let saved = notes_store::load_in(&data, &repo);
        assert_eq!(
            saved.len(),
            2,
            "the retry saved the note the failure missed too"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    fn new_note(text: &str) -> NewNote {
        NewNote {
            path: None,
            side: Side::Modified,
            lines: None,
            kind: "Problem".into(),
            text: text.into(),
            source: None,
        }
    }

    /// CR-44: a note id is never handed out twice, so an editor still holding
    /// a deleted note's id can't overwrite the note that replaced it.
    #[gpui::test]
    fn a_deleted_notes_id_is_not_given_to_the_next_note(cx: &mut TestAppContext) {
        let model = cx.update(|cx| ReviewNotes::for_root_in(&scratch("ids"), None, cx));
        let first = model.update(cx, |m, cx| m.add(new_note("first"), cx));
        model.update(cx, |m, cx| m.delete(&first, cx));
        let second = model.update(cx, |m, cx| m.add(new_note("second"), cx));
        assert_ne!(first, second, "the id of a deleted note stays retired");
        model.update(cx, |m, cx| m.edit(&first, "Nit".into(), "stale".into(), cx));
        let notes = model.read_with(cx, |m, _| m.notes().to_vec());
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "second", "the stale editor changes nothing");
        let _ = std::fs::remove_dir_all(scratch("ids"));
    }

    #[test]
    fn saved_kinds_read_back_and_bad_values_give_the_defaults() {
        let dir = scratch("kinds");
        let file = dir.join("settings.json");
        let kinds = vec![NoteKind {
            name: "Bug".into(),
            color: "danger".into(),
        }];
        themes::write_key(&file, KINDS_KEY, review_notes::kinds_to_value(&kinds)).unwrap();
        assert_eq!(saved_kinds(&file), Some(kinds));
        for bad in [serde_json::json!([]), serde_json::json!("nope")] {
            themes::write_key(&file, KINDS_KEY, bad).unwrap();
            assert_eq!(saved_kinds(&file), None, "follows the defaults");
        }
        assert_eq!(saved_kinds(&dir.join("missing.json")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
