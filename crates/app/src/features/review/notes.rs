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

/// Use `kinds` from now on and keep them in `settings` (when there is one).
pub fn set_kinds(kinds: Vec<NoteKind>, settings: Option<&Path>, cx: &mut App) {
    if let Some(path) = settings
        && let Err(err) = themes::write_key(path, KINDS_KEY, review_notes::kinds_to_value(&kinds))
    {
        eprintln!("gentle-shell-gpui: could not save the note kinds: {err}");
    }
    cx.set_global(Kinds(Some(kinds), true));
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

pub struct ReviewNotes {
    root: PathBuf,
    /// The app's folder the notes are kept in; `None` keeps them in memory.
    dir: Option<PathBuf>,
    notes: Vec<Note>,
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
        let model = cx.new(|_| Self {
            root: root.to_path_buf(),
            dir,
            notes,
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
        let order = review_notes::next_order(&self.notes);
        let anchor = match (&new.lines, &new.source) {
            (Some(range), Some(text)) => Anchor::capture(text, *range),
            _ => Anchor::default(),
        };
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

    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(dir) = &self.dir
            && let Err(err) = notes_store::save_in(dir, &self.root, &self.notes)
        {
            eprintln!("gentle-shell-gpui: could not save the review notes: {err}");
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gentle_core::review_notes::{self, NoteKind, Side};
    use gpui_kit::TestAppContext;

    use super::{KINDS_KEY, NewNote, ReviewNotes, saved_kinds};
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
        std::os::unix::fs::symlink(&repo, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&repo, &link).unwrap();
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
