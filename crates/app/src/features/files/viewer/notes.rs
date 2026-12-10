//! Review notes in a working-tree diff: the 💬 annotate toggle, the inline
//! editor and saved notes under their lines (the kit's annotations), the
//! gutter dots and soft backgrounds, and the file's own notes above the diff.
//! The notes themselves live in the shared [`ReviewNotes`] model.

use std::rc::Rc;

use gentle_core::review_notes::{LineRange, Note, NoteKind, Side as NoteSide, Status};
use gpui_kit::component::diff::{
    DiffAnnotation, DiffDecoration, DiffGutterMarker, DiffLineRange, DiffSide,
};

use super::*;
use crate::features::review::{self, NewNote, ReviewNotes};
use crate::shared::note_editor::{self, NoteEditor, NoteEditorEvent};

/// A diff's link to the notes of its repository.
pub(super) struct NotesHook {
    model: Entity<ReviewNotes>,
    /// The file's path from the repository's top level: how its notes name it.
    rel: String,
    draft: Option<Draft>,
    _observe: Subscription,
}

/// The editor open in the diff, for a new note or an existing one.
struct Draft {
    /// `None` is a note on the whole file.
    target: Option<(DiffSide, LineRange)>,
    editing: Option<String>,
    /// The editor asks for the follow-up of the note being reopened.
    reopen: bool,
    editor: Entity<NoteEditor>,
    /// The file's text on the note's side, read while the user types, to
    /// anchor the lines with; read when the note is saved if it is not yet.
    source: Option<String>,
    _events: Subscription,
    _read: Task<()>,
}

/// An open editor's content, to carry over a reload of the diff.
pub(super) struct DraftSeed {
    target: Option<(DiffSide, LineRange)>,
    editing: Option<String>,
    reopen: bool,
    kind: Option<String>,
    text: String,
}

/// `abs` relative to the repository's top level `root`; `fallback` (relative
/// to the folder the diff was opened in) when it is not inside it.
fn repo_rel(root: &Path, abs: &Path, fallback: &str) -> String {
    let canon = |p: &Path| {
        p.canonicalize().ok().or_else(|| {
            let dir = p.parent()?.canonicalize().ok()?;
            Some(dir.join(p.file_name()?))
        })
    };
    canon(abs)
        .zip(canon(root))
        .and_then(|(abs, root)| {
            let rel = abs.strip_prefix(&root).ok()?;
            Some(rel.to_string_lossy().replace('\\', "/"))
        })
        .unwrap_or_else(|| fallback.to_string())
}

/// The file's text on `side`: the work tree's, or `HEAD`'s, which git reads
/// from the repository's top level with the path from there.
fn read_side(root: &Path, abs: &Path, rel: &str, side: DiffSide) -> Option<String> {
    match side {
        DiffSide::Modified => std::fs::read_to_string(abs).ok(),
        DiffSide::Original => git::run(&Folder::here(root), &["show", &format!("HEAD:{rel}")]).ok(),
    }
}

/// What a row under a line shows.
#[derive(Clone)]
pub(super) enum Row {
    Card(Box<Note>, Hsla),
    Editor(Entity<NoteEditor>),
}

/// What the notes add to the kit's `Diff`.
pub(super) struct Layers {
    pub annotations: Vec<DiffAnnotation>,
    pub rows: Rc<Vec<(ElementId, Row)>>,
    pub decorations: Vec<DiffDecoration>,
    pub markers: Vec<DiffGutterMarker>,
    pub dots: Rc<Vec<(ElementId, Hsla)>>,
}

/// Draws the annotation `id` asks for, with `view` to act on its buttons.
pub(super) fn render_row(
    rows: &[(ElementId, Row)],
    id: &ElementId,
    view: &WeakEntity<FileView>,
    cx: &App,
) -> AnyElement {
    match rows.iter().find(|(row, _)| row == id) {
        Some((_, Row::Editor(editor))) => editor.clone().into_any_element(),
        Some((_, Row::Card(note, color))) => card(note, *color, view, cx),
        None => div().into_any_element(),
    }
}

fn card(note: &Note, color: Hsla, view: &WeakEntity<FileView>, cx: &App) -> AnyElement {
    let (edit_view, id) = (view.clone(), note.id.clone());
    let (delete_view, delete_id) = (view.clone(), note.id.clone());
    let (resolve_view, resolve_id) = (view.clone(), note.id.clone());
    let (reopen_view, reopen_id) = (view.clone(), note.id.clone());
    note_editor::note_card_with(
        note,
        color,
        cx,
        move |window, cx| {
            let _ = edit_view.update(cx, |this, cx| this.edit_note(&id, window, cx));
        },
        move |_, cx| {
            let _ = delete_view.update(cx, |this, cx| this.delete_note(&delete_id, cx));
        },
        note_editor::lifecycle_extras(
            note,
            false,
            move |_, cx| {
                let _ = resolve_view.update(cx, |this, cx| this.resolve_note(&resolve_id, cx));
            },
            move |window, cx| {
                let _ =
                    reopen_view.update(cx, |this, cx| this.start_reopen(&reopen_id, window, cx));
            },
        ),
    )
}

impl FileView {
    /// Let this diff show and take the notes of its repository. Only the work
    /// tree's diff of a file on this computer does: not a commit's, not
    /// another machine's.
    pub fn set_notes(&mut self, model: Entity<ReviewNotes>, cx: &mut Context<Self>) {
        if self.commit.is_some() || self.machine_folder().is_some() || !self.diff {
            return;
        }
        let observe = cx.observe(&model, |_, _, cx| cx.notify());
        let rel = self.patch.as_ref().map_or_else(String::new, |p| {
            repo_rel(model.read(cx).root(), &self.path, &p.rel)
        });
        self.notes = Some(NotesHook {
            model,
            rel,
            draft: None,
            _observe: observe,
        });
        cx.notify();
    }

    /// Whether this pane is a diff that can hold notes.
    pub fn offers_notes(&self) -> bool {
        self.notes.is_some() && matches!(self.body, Body::Diff(_))
    }

    /// Whether the diff offers adding notes (the 💬 toggle is on).
    pub fn annotating(&self) -> bool {
        self.annotate && self.offers_notes()
    }

    /// Turn the 💬 annotate toggle on or off. Off, the diff offers no "+"
    /// (and drops an editor left open); the notes already written still show.
    pub fn set_annotate(&mut self, on: bool, cx: &mut Context<Self>) {
        self.annotate = on;
        // An editor with text in it stays: what was typed is not lost to a
        // toggle. An empty one is dropped.
        let empty = self.notes.as_ref().is_some_and(|h| {
            h.draft
                .as_ref()
                .is_some_and(|d| d.editor.read(cx).text(cx).trim().is_empty())
        });
        if !on
            && empty
            && let Some(hook) = &mut self.notes
        {
            hook.draft = None;
        }
        cx.notify();
    }

    /// The notes of this file, on lines or not.
    pub(super) fn note_count(&self, cx: &App) -> usize {
        self.notes
            .as_ref()
            .map_or(0, |hook| hook.model.read(cx).count(&hook.rel))
    }

    /// Whether this is the diff of the file at `path`.
    pub fn is_diff_of(&self, path: &Path) -> bool {
        self.diff && self.path == path
    }

    /// What the editor open in this diff holds, when it has text.
    fn draft_seed(&self, cx: &App) -> Option<DraftSeed> {
        let draft = self.notes.as_ref()?.draft.as_ref()?;
        let text = draft.editor.read(cx).text(cx);
        (!text.trim().is_empty()).then(|| DraftSeed {
            target: draft.target,
            editing: draft.editing.clone(),
            reopen: draft.reopen,
            kind: (!draft.reopen).then(|| draft.editor.read(cx).kind().to_string()),
            text,
        })
    }

    /// This diff replaces `old` (the same file, loaded again): open the
    /// editor `old` had open with its text, so a reload loses nothing typed.
    pub fn keep_note_draft_of(
        &mut self,
        old: &Entity<FileView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(seed) = old.read(cx).draft_seed(cx) {
            self.open_editor(seed, window, cx);
        }
    }

    /// The file was loaded again: find its notes in the text it has now;
    /// those whose code is gone become Outdated.
    pub(super) fn relocate_notes(&mut self, cx: &mut Context<Self>) {
        let Some(hook) = &self.notes else { return };
        if hook.model.read(cx).count(&hook.rel) == 0 {
            return;
        }
        let (model, rel, path) = (hook.model.clone(), hook.rel.clone(), self.path.clone());
        // Whatever an open editor read before is of the file as it was.
        if let Some(draft) = self.notes.as_mut().and_then(|h| h.draft.as_mut()) {
            draft.source = None;
        }
        cx.spawn(async move |_, cx| {
            let text = cx
                .background_executor()
                .spawn(async move {
                    match std::fs::read_to_string(&path) {
                        Ok(text) => Some(text),
                        // A deleted file has no lines left to anchor to.
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                            Some(String::new())
                        }
                        Err(_) => None,
                    }
                })
                .await;
            if let Some(text) = text {
                model.update(cx, |model, cx| model.relocate_file(&rel, &text, cx));
            }
        })
        .detach();
    }

    /// The kit's "+" gave a line or a range: open the editor under its end.
    pub(super) fn start_note(
        &mut self,
        range: &DiffLineRange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.annotating() {
            return;
        }
        // A range that runs across sides is noted on the side it ends on.
        let (side, start, end) = if range.side() == range.end_side() {
            (
                range.side(),
                range.start().min(range.end()),
                range.start().max(range.end()),
            )
        } else {
            (range.end_side(), range.end(), range.end())
        };
        let lines = LineRange {
            start: start as u32,
            end: end as u32,
        };
        self.open_editor(
            DraftSeed {
                target: Some((side, lines)),
                editing: None,
                reopen: false,
                kind: None,
                text: String::new(),
            },
            window,
            cx,
        );
    }

    /// The file's own note: its editor opens above the diff.
    pub(super) fn start_file_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotating() {
            self.open_editor(
                DraftSeed {
                    target: None,
                    editing: None,
                    reopen: false,
                    kind: None,
                    text: String::new(),
                },
                window,
                cx,
            );
        }
    }

    fn note(&self, id: &str, cx: &App) -> Option<Note> {
        let hook = self.notes.as_ref()?;
        hook.model
            .read(cx)
            .notes()
            .iter()
            .find(|n| n.id == id)
            .cloned()
    }

    /// Where a note's editor opens: under its lines; an outdated note's
    /// lines are gone from the diff, so it opens above it.
    fn editor_target(note: &Note) -> Option<(DiffSide, LineRange)> {
        if note.status == Status::Outdated {
            return None;
        }
        note.lines.map(|lines| {
            let side = match note.side {
                NoteSide::Original => DiffSide::Original,
                NoteSide::Modified => DiffSide::Modified,
            };
            (side, lines)
        })
    }

    pub(super) fn edit_note(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.note(id, cx) else {
            return;
        };
        let seed = DraftSeed {
            target: Self::editor_target(&note),
            editing: Some(note.id.clone()),
            reopen: false,
            kind: Some(note.kind.clone()),
            text: note.text.clone(),
        };
        self.open_editor(seed, window, cx);
    }

    /// ↺ on a sent note: ask for the follow-up the agent gets next time.
    pub(super) fn start_reopen(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.note(id, cx) else {
            return;
        };
        let seed = DraftSeed {
            target: Self::editor_target(&note),
            editing: Some(note.id.clone()),
            reopen: true,
            kind: None,
            text: note.follow_up.clone().unwrap_or_default(),
        };
        self.open_editor(seed, window, cx);
    }

    pub(super) fn resolve_note(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(hook) = &self.notes {
            hook.model.update(cx, |m, cx| m.resolve(id, cx));
        }
    }

    fn open_editor(&mut self, seed: DraftSeed, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(hook), true) = (&self.notes, self.patch.is_some()) else {
            return;
        };
        let (root, rel) = (hook.model.read(cx).root().to_path_buf(), hook.rel.clone());
        let DraftSeed {
            target,
            editing,
            reopen,
            kind,
            text,
        } = seed;
        let editor = if reopen {
            cx.new(|cx| NoteEditor::follow_up(&text, window, cx))
        } else {
            let kinds = review::kinds(cx);
            cx.new(|cx| NoteEditor::new(kinds, kind.as_deref(), &text, window, cx))
        };
        let events = cx.subscribe_in(&editor, window, |this, _, event, window, cx| {
            this.on_editor(event, window, cx)
        });
        // The anchor needs the file's text on the side the note is on.
        let read = target.map(|(side, _)| {
            let path = self.path.clone();
            cx.spawn(async move |this, cx| {
                let text = cx
                    .background_executor()
                    .spawn(async move { read_side(&root, &path, &rel, side) })
                    .await;
                let _ = this.update(cx, |this, _| {
                    if let Some(draft) = this.notes.as_mut().and_then(|h| h.draft.as_mut()) {
                        draft.source = text;
                    }
                });
            })
        });
        if let Some(hook) = &mut self.notes {
            hook.draft = Some(Draft {
                target,
                editing,
                reopen,
                editor,
                source: None,
                _events: events,
                _read: read.unwrap_or_else(|| Task::ready(())),
            });
        }
        cx.notify();
    }

    fn on_editor(&mut self, event: &NoteEditorEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hook) = &mut self.notes else { return };
        let Some(draft) = hook.draft.take() else {
            return;
        };
        if let NoteEditorEvent::Save { kind, text } = event {
            let model = hook.model.clone();
            match (draft.editing, draft.reopen) {
                (Some(id), true) => model.update(cx, |m, cx| m.reopen(&id, text, cx)),
                (Some(id), false) => {
                    model.update(cx, |m, cx| m.edit(&id, kind.clone(), text.clone(), cx))
                }
                (None, _) => {
                    // The read that was anchoring the lines may not have
                    // finished: read now, so no note is saved without its
                    // anchor.
                    let source = draft.source.clone().or_else(|| {
                        let (side, _) = draft.target?;
                        let root = model.read(cx).root().to_path_buf();
                        read_side(&root, &self.path, &hook.rel, side)
                    });
                    let new = NewNote {
                        path: Some(hook.rel.clone()),
                        side: match draft.target {
                            Some((DiffSide::Original, _)) => NoteSide::Original,
                            _ => NoteSide::Modified,
                        },
                        lines: draft.target.map(|(_, lines)| lines),
                        kind: kind.clone(),
                        text: text.clone(),
                        source,
                    };
                    model.update(cx, |m, cx| {
                        m.add(new, cx);
                    });
                }
            }
        }
        // Back to the diff, whose keys the editor had.
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn delete_note(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(hook) = &self.notes {
            hook.model.update(cx, |m, cx| m.delete(id, cx));
        }
    }

    /// Everything the notes add to the diff; `None` without notes to show or
    /// take.
    pub(super) fn note_layers(&self, cx: &mut Context<Self>) -> Option<Layers> {
        let hook = self.notes.as_ref()?;
        let rel = hook.rel.clone();
        let kinds: Vec<NoteKind> = review::kinds(cx);
        let key = self.diff_key.clone();
        let editing = hook.draft.as_ref().and_then(|d| d.editing.clone());
        let mut layers = Layers {
            annotations: Vec::new(),
            rows: Rc::default(),
            decorations: Vec::new(),
            markers: Vec::new(),
            dots: Rc::default(),
        };
        let (mut rows, mut dots) = (Vec::new(), Vec::new());
        for note in hook.model.read(cx).line_notes(&rel) {
            let Some(lines) = note.lines else { continue };
            // Its lines are gone: it is listed above the diff instead.
            if note.status == Status::Outdated {
                continue;
            }
            let side = match note.side {
                NoteSide::Original => DiffSide::Original,
                NoteSide::Modified => DiffSide::Modified,
            };
            let color = note_editor::color_of(&kinds, &note.kind);
            layers.decorations.push(
                DiffDecoration::new(DiffLineRange::new(
                    key.clone(),
                    side,
                    lines.start as usize,
                    lines.end as usize,
                ))
                .with_background(color.opacity(0.08)),
            );
            let dot: ElementId = SharedString::from(format!("note-dot-{}", note.id)).into();
            layers.markers.push(
                DiffGutterMarker::new(
                    dot.clone(),
                    DiffLinePosition::new(key.clone(), side, lines.start as usize),
                )
                .with_label(note.kind.clone()),
            );
            dots.push((dot, color));
            if editing.as_deref() == Some(note.id.as_str()) {
                continue;
            }
            let id: ElementId = SharedString::from(format!("note-{}", note.id)).into();
            layers.annotations.push(DiffAnnotation::line(
                id.clone(),
                DiffLinePosition::new(key.clone(), side, lines.end as usize),
            ));
            rows.push((id, Row::Card(Box::new(note.clone()), color)));
        }
        if let Some(Draft {
            target: Some((side, lines)),
            editor,
            ..
        }) = &hook.draft
        {
            let id: ElementId = SharedString::from("note-draft").into();
            layers.annotations.push(DiffAnnotation::line(
                id.clone(),
                DiffLinePosition::new(key, *side, lines.end as usize),
            ));
            rows.push((id, Row::Editor(editor.clone())));
        }
        layers.rows = Rc::new(rows);
        layers.dots = Rc::new(dots);
        Some(layers)
    }

    /// The file's own notes and, with annotate on, the way to add one, above
    /// the diff.
    pub(super) fn render_file_notes(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.offers_notes() {
            return None;
        }
        let hook = self.notes.as_ref()?;
        let rel = &hook.rel;
        let kinds = review::kinds(cx);
        let view = cx.entity().downgrade();
        let editing = hook.draft.as_ref().and_then(|d| d.editing.clone());
        let mut notes: Vec<Note> = hook.model.read(cx).file_notes(rel).cloned().collect();
        notes.extend(hook.model.read(cx).outdated(Some(rel)).cloned());
        let draft = hook
            .draft
            .as_ref()
            .filter(|d| d.target.is_none())
            .map(|d| d.editor.clone());
        let annotating = self.annotating();
        if notes.is_empty() && draft.is_none() && !annotating {
            return None;
        }
        let cards = notes
            .iter()
            .filter(|n| editing.as_deref() != Some(n.id.as_str()))
            .map(|n| card(n, note_editor::color_of(&kinds, &n.kind), &view, cx))
            .collect::<Vec<_>>();
        Some(
            v_flex()
                .flex_none()
                .w_full()
                .id("file-notes")
                .max_h(rems(18.))
                .overflow_y_scroll()
                .children(cards)
                .children(draft)
                .when(
                    annotating && hook.draft.as_ref().is_none_or(|d| d.target.is_some()),
                    |d| {
                        d.child(
                            h_flex().px_3().py_1().child(
                                ActionButton::new("file-note-add")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::Plus))
                                    .label(language::text(cx, "review_notes.file.add"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_file_note(window, cx)
                                    })),
                            ),
                        )
                    },
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gentle_core::review_notes::{LineRange, NoteKind, Side, Status};
    use gpui_kit::component::diff::{DiffLineRange, DiffSide};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{FileView, ReviewNotes};
    use crate::features::git;
    use crate::features::review::{notes_store, set_kinds};

    struct Rig {
        root: PathBuf,
        data: PathBuf,
        model: Entity<ReviewNotes>,
        view: Entity<FileView>,
    }

    fn kinds() -> Vec<NoteKind> {
        ["Problem", "Nit"]
            .iter()
            .map(|n| NoteKind {
                name: n.to_string(),
                color: "info".into(),
            })
            .collect()
    }

    /// A diff of `edit.txt` (HEAD `a b`, work tree `a c d`) taking notes
    /// kept in a temp data dir, never the real one.
    fn rig<'a>(cx: &'a mut TestAppContext, name: &str) -> Option<(Rig, &'a mut VisualTestContext)> {
        let repo = git::tests::stat_dirty_repo(name)?;
        let root = repo.to_path_buf();
        let data =
            std::env::temp_dir().join(format!("gs-notes-data-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let model = cx.update(|cx| {
            set_kinds(kinds(), None, cx);
            ReviewNotes::for_root_in(&root, Some(data.clone()), cx)
        });
        let path = root.join("edit.txt");
        let dir = root.clone();
        let (view, cx) =
            cx.add_window_view(move |window, cx| FileView::diff(dir, path, window, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| v.set_notes(model.clone(), cx));
        Some((
            Rig {
                root,
                data,
                model,
                view,
            },
            cx,
        ))
    }

    fn range(
        rig: &Rig,
        cx: &mut VisualTestContext,
        side: DiffSide,
        a: usize,
        b: usize,
    ) -> DiffLineRange {
        let key = rig.view.read_with(cx, |v, _| v.diff_key.clone());
        DiffLineRange::new(key, side, a, b)
    }

    fn typed_save(rig: &Rig, cx: &mut VisualTestContext, text: &'static str) {
        cx.run_until_parked();
        let editor = rig.view.read_with(cx, |v, _| {
            v.notes
                .as_ref()
                .unwrap()
                .draft
                .as_ref()
                .unwrap()
                .editor
                .clone()
        });
        cx.update(|window, cx| editor.update(cx, |e, cx| e.set_text(text, window, cx)));
        editor.update(cx, |e, cx| e.save(cx));
        cx.run_until_parked();
    }

    fn has_draft(rig: &Rig, cx: &VisualTestContext) -> bool {
        rig.view.read_with(cx, |v, _| {
            v.notes.as_ref().is_some_and(|h| h.draft.is_some())
        })
    }

    #[gpui::test]
    fn annotate_off_offers_no_add_but_existing_notes_still_show(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-off") else {
            return;
        };
        rig.model.update(cx, |m, cx| {
            m.add(
                super::NewNote {
                    path: Some("edit.txt".into()),
                    side: Side::Modified,
                    lines: Some(LineRange { start: 2, end: 2 }),
                    kind: "Problem".into(),
                    text: "why c?".into(),
                    source: None,
                },
                cx,
            );
        });
        rig.view.read_with(cx, |v, _| {
            assert!(v.offers_notes());
            assert!(!v.annotating(), "off by default: no \"+\" is registered");
        });
        let r = range(&rig, cx, DiffSide::Modified, 2, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        assert!(!has_draft(&rig, cx), "no editor opens while off");
        let shown = rig.view.update(cx, |v, cx| {
            let l = v.note_layers(cx).unwrap();
            (l.annotations.len(), l.markers.len(), l.decorations.len())
        });
        assert_eq!(shown, (1, 1, 1), "the note's box, dot and background show");
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn annotating_a_range_saves_a_draft_with_its_anchor_and_persists(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-on") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let r = range(&rig, cx, DiffSide::Modified, 3, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        assert!(has_draft(&rig, cx));
        typed_save(&rig, cx, "tighten this");
        assert!(!has_draft(&rig, cx), "the editor closes on save");
        let notes = rig.model.read_with(cx, |m, _| m.notes().to_vec());
        assert_eq!(notes.len(), 1);
        let n = &notes[0];
        assert_eq!(n.path.as_deref(), Some("edit.txt"));
        assert_eq!(n.side, Side::Modified);
        assert_eq!(n.lines, Some(LineRange { start: 2, end: 3 }));
        assert_eq!(
            (n.kind.as_str(), n.text.as_str()),
            ("Problem", "tighten this")
        );
        assert_eq!(n.status, Status::Draft);
        assert_eq!(n.anchor.lines, ["c", "d"]);
        assert_eq!(n.anchor.before, ["a"]);
        assert_eq!(
            notes_store::load_in(&rig.data, &rig.root),
            notes,
            "kept on disk"
        );
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn a_note_on_the_original_side_anchors_to_heads_text(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-orig") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let r = range(&rig, cx, DiffSide::Original, 2, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        typed_save(&rig, cx, "why was b removed");
        let n = rig.model.read_with(cx, |m, _| m.notes()[0].clone());
        assert_eq!(n.side, Side::Original);
        assert_eq!(n.anchor.lines, ["b"]);
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn escape_cancels_without_saving_and_notes_can_be_edited_and_deleted(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-edit") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let r = range(&rig, cx, DiffSide::Modified, 2, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        cx.simulate_keystrokes("escape");
        assert!(!has_draft(&rig, cx), "Esc closes the editor");
        assert!(rig.model.read_with(cx, |m, _| m.notes().is_empty()));
        assert!(notes_store::load_in(&rig.data, &rig.root).is_empty());

        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        typed_save(&rig, cx, "first");
        let id = rig.model.read_with(cx, |m, _| m.notes()[0].id.clone());
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.edit_note(&id, window, cx));
        });
        let editor = rig.view.read_with(cx, |v, _| {
            v.notes
                .as_ref()
                .unwrap()
                .draft
                .as_ref()
                .unwrap()
                .editor
                .clone()
        });
        editor.update(cx, |e, cx| e.cycle_kind(false, cx));
        typed_save(&rig, cx, "second");
        let notes = rig.model.read_with(cx, |m, _| m.notes().to_vec());
        assert_eq!(notes.len(), 1, "editing replaces, it doesn't add");
        assert_eq!(
            (notes[0].kind.as_str(), notes[0].text.as_str()),
            ("Nit", "second")
        );
        assert_eq!(notes_store::load_in(&rig.data, &rig.root), notes);

        rig.view.update(cx, |v, cx| v.delete_note(&id, cx));
        assert!(rig.model.read_with(cx, |m, _| m.notes().is_empty()));
        assert!(notes_store::load_in(&rig.data, &rig.root).is_empty());
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn a_file_note_has_no_lines_and_counts_for_the_file(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-file") else {
            return;
        };
        assert!(
            rig.view
                .update(cx, |v, cx| v.render_file_notes(cx))
                .is_none()
        );
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_file_note(window, cx));
        });
        typed_save(&rig, cx, "split this file");
        let n = rig.model.read_with(cx, |m, _| m.notes()[0].clone());
        assert_eq!((n.path.as_deref(), n.lines), (Some("edit.txt"), None));
        assert_eq!(rig.view.read_with(cx, |v, cx| v.note_count(cx)), 1);
        assert!(
            rig.view
                .update(cx, |v, cx| v.render_file_notes(cx))
                .is_some()
        );
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn file_notes_are_not_shown_inside_edit_here_and_come_back(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-edit-here") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_file_note(window, cx));
        });
        typed_save(&rig, cx, "file note");
        let shown = |cx: &mut VisualTestContext| {
            rig.view
                .update(cx, |v, cx| v.render_file_notes(cx))
                .is_some()
        };
        assert!(shown(cx), "the note shows above the diff");
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.toggle_edit_here(window, cx));
        });
        cx.run_until_parked();
        assert!(
            rig.view
                .read_with(cx, |v, _| matches!(v.body, super::super::Body::Compare(_))),
            "in Edit here"
        );
        assert!(!shown(cx), "no file note inside Edit here");
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.toggle_edit_here(window, cx));
        });
        cx.run_until_parked();
        assert!(shown(cx), "the note is back after leaving");
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn the_annotate_choice_is_kept_like_the_other_diff_choices(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-choice") else {
            return;
        };
        assert!(
            !rig.view.read_with(cx, |v, _| v.choices().annotate),
            "off by default"
        );
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let choices = rig.view.read_with(cx, |v, _| v.choices());
        assert!(choices.annotate);
        let (root, model) = (rig.root.clone(), rig.model.clone());
        let (next, cx) = cx.add_window_view(move |window, cx| {
            let mut v =
                FileView::diff_with(root.clone(), root.join("new.txt"), choices, window, cx);
            v.set_notes(model, cx);
            v
        });
        cx.run_until_parked();
        assert!(
            next.read_with(cx, |v, _| v.annotating()),
            "the next diff opens annotating"
        );
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    #[gpui::test]
    fn commit_diffs_take_no_notes_and_line_clicks_still_select_the_change(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-commit") else {
            return;
        };
        let (root, model) = (rig.root.clone(), rig.model.clone());
        let head = git::run(&git::Folder::here(&root), &["rev-parse", "HEAD"]).unwrap();
        let head = head.trim().to_string();
        let (commit, cx) = cx.add_window_view(move |window, cx| {
            let mut v =
                FileView::commit_diff(root.clone(), root.join("edit.txt"), head, None, window, cx);
            v.set_notes(model, cx);
            v
        });
        cx.run_until_parked();
        commit.read_with(cx, |v, _| {
            assert!(!v.offers_notes(), "a commit's diff has no notes");
            assert!(!v.annotating());
        });
        // PRESERVE: a click on a line still makes its change the current one.
        rig.view.update(cx, |v, _| {
            let key = v.diff_key.clone();
            v.select_line(&gpui_kit::component::diff::DiffLinePosition::new(
                key,
                DiffSide::Modified,
                2,
            ));
            assert!(v.current.is_some());
        });
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    fn draft_editor(
        rig: &Rig,
        cx: &VisualTestContext,
    ) -> Entity<crate::shared::note_editor::NoteEditor> {
        rig.view.read_with(cx, |v, _| {
            v.notes
                .as_ref()
                .unwrap()
                .draft
                .as_ref()
                .unwrap()
                .editor
                .clone()
        })
    }

    fn add_note(
        rig: &Rig,
        cx: &mut VisualTestContext,
        side: Side,
        line: u32,
        source: &str,
    ) -> String {
        rig.model.update(cx, |m, cx| {
            m.add(
                super::NewNote {
                    path: Some("edit.txt".into()),
                    side,
                    lines: Some(LineRange {
                        start: line,
                        end: line,
                    }),
                    kind: "Problem".into(),
                    text: format!("note on {line}"),
                    source: Some(source.into()),
                },
                cx,
            )
        })
    }

    fn reload(rig: &Rig, cx: &mut VisualTestContext) {
        cx.update(|window, cx| rig.view.update(cx, |v, cx| v.load_diff(false, window, cx)));
        cx.run_until_parked();
    }

    /// Advisory (a): saving before the anchor's text was read still anchors
    /// the note, on either side of the diff.
    #[gpui::test]
    fn a_note_saved_before_the_anchor_read_finished_still_has_its_anchor(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-race") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        for (side, line, want) in [(DiffSide::Modified, 2, "c"), (DiffSide::Original, 2, "b")] {
            let r = range(&rig, cx, side, line, line);
            cx.update(|window, cx| rig.view.update(cx, |v, cx| v.start_note(&r, window, cx)));
            // No run_until_parked: the background read has not been polled.
            let editor = draft_editor(&rig, cx);
            cx.update(|window, cx| editor.update(cx, |e, cx| e.set_text("race", window, cx)));
            editor.update(cx, |e, cx| e.save(cx));
            let n = rig
                .model
                .read_with(cx, |m, _| m.notes().last().unwrap().clone());
            assert_eq!(n.anchor.lines, [want], "{side:?}: anchored at save time");
            cx.run_until_parked();
        }
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    /// Advisory (c): from a diff opened in a subfolder, the note is named from
    /// the repository's top level and an Original-side anchor reads
    /// `HEAD:<that path>` there.
    #[gpui::test]
    fn notes_in_a_subfolder_diff_use_the_repo_relative_path_and_heads_text(
        cx: &mut TestAppContext,
    ) {
        let Some(repo) = git::tests::stat_dirty_repo("notes-sub") else {
            return;
        };
        let root = repo.to_path_buf();
        let sh = |args: &[&str]| git::run(&repo, args).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/deep.txt"), "p\nq\n").unwrap();
        sh(&["add", "sub/deep.txt"]);
        sh(&["commit", "-q", "-m", "deep"]);
        std::fs::write(root.join("sub/deep.txt"), "p\nr\n").unwrap();
        let data = std::env::temp_dir().join(format!("gs-notes-data-sub-{}", std::process::id()));
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let model = cx.update(|cx| {
            set_kinds(kinds(), None, cx);
            ReviewNotes::for_root_in(&root, Some(data.clone()), cx)
        });
        let (folder, file) = (root.join("sub"), root.join("sub/deep.txt"));
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let mut v = FileView::diff(folder, file, window, cx);
            v.set_annotate(true, cx);
            v
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| v.set_notes(model.clone(), cx));
        let key = view.read_with(cx, |v, _| v.diff_key.clone());
        let r = DiffLineRange::new(key, DiffSide::Original, 2, 2);
        cx.update(|window, cx| view.update(cx, |v, cx| v.start_note(&r, window, cx)));
        let editor = view.read_with(cx, |v, _| {
            v.notes
                .as_ref()
                .unwrap()
                .draft
                .as_ref()
                .unwrap()
                .editor
                .clone()
        });
        cx.update(|window, cx| editor.update(cx, |e, cx| e.set_text("why q", window, cx)));
        editor.update(cx, |e, cx| e.save(cx));
        let n = model.read_with(cx, |m, _| m.notes()[0].clone());
        assert_eq!(n.path.as_deref(), Some("sub/deep.txt"));
        assert_eq!(n.anchor.lines, ["q"]);
        assert_eq!(view.read_with(cx, |v, cx| v.note_count(cx)), 1);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Advisory (b): switching the 💬 toggle off keeps an editor that has
    /// text (it is not silently lost) and drops an empty one.
    #[gpui::test]
    fn switching_annotate_off_keeps_typed_text_and_drops_an_empty_editor(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-toggle") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let r = range(&rig, cx, DiffSide::Modified, 2, 2);
        cx.update(|window, cx| rig.view.update(cx, |v, cx| v.start_note(&r, window, cx)));
        rig.view.update(cx, |v, cx| v.set_annotate(false, cx));
        assert!(!has_draft(&rig, cx), "an empty editor goes with the toggle");
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        cx.update(|window, cx| rig.view.update(cx, |v, cx| v.start_note(&r, window, cx)));
        let editor = draft_editor(&rig, cx);
        cx.update(|window, cx| editor.update(cx, |e, cx| e.set_text("half a thought", window, cx)));
        rig.view.update(cx, |v, cx| v.set_annotate(false, cx));
        assert!(has_draft(&rig, cx), "typed text survives the toggle");
        assert_eq!(
            draft_editor(&rig, cx).read_with(cx, |e, cx| e.text(cx)),
            "half a thought"
        );
        typed_save(&rig, cx, "half a thought, done");
        assert_eq!(rig.model.read_with(cx, |m, _| m.notes().len()), 1);
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    /// S8: after the file changed and the diff reloaded, its notes are
    /// relocated and saved; a note whose code is gone is Outdated, no longer
    /// inline and listed above the diff, where it can be resolved or deleted.
    #[gpui::test]
    fn a_reload_relocates_the_files_notes_and_lists_the_outdated_ones(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-reload") else {
            return;
        };
        let kept = add_note(&rig, cx, Side::Modified, 3, "a\nc\nd\n");
        let lost = add_note(&rig, cx, Side::Modified, 2, "a\nc\nd\n");
        std::fs::write(rig.root.join("edit.txt"), "zero\na\nq\nd\n").unwrap();
        reload(&rig, cx);
        let notes = rig.model.read_with(cx, |m, _| m.notes().to_vec());
        let by = |id: &str| notes.iter().find(|n| n.id == id).unwrap().clone();
        assert_eq!(
            by(&kept).lines,
            Some(LineRange { start: 4, end: 4 }),
            "d moved down"
        );
        assert_eq!(by(&lost).status, Status::Outdated, "c is gone");
        assert_eq!(notes_store::load_in(&rig.data, &rig.root), notes, "saved");
        let inline = rig
            .view
            .update(cx, |v, cx| v.note_layers(cx).unwrap().annotations.len());
        assert_eq!(inline, 1, "only the live note is inline");
        assert!(
            rig.view
                .update(cx, |v, cx| v.render_file_notes(cx))
                .is_some(),
            "outdated listed"
        );
        cx.update(|_, cx| rig.view.update(cx, |v, cx| v.resolve_note(&lost, cx)));
        assert_eq!(
            rig.model
                .read_with(cx, |m, _| m.outdated(Some("edit.txt")).count()),
            0
        );
        assert!(
            rig.view
                .update(cx, |v, cx| v.render_file_notes(cx))
                .is_none(),
            "nothing left to list"
        );
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    /// S8: Reopen asks for a follow-up that the next prompt carries; Resolve
    /// closes the note.
    #[gpui::test]
    fn a_sent_note_can_be_reopened_with_a_follow_up_or_resolved(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-lifecycle") else {
            return;
        };
        let id = add_note(&rig, cx, Side::Modified, 2, "a\nc\nd\n");
        rig.model
            .update(cx, |m, cx| m.mark_sent(std::slice::from_ref(&id), 1, cx));
        cx.update(|window, cx| rig.view.update(cx, |v, cx| v.start_reopen(&id, window, cx)));
        assert!(has_draft(&rig, cx), "the follow-up editor opens");
        typed_save(&rig, cx, "also handle empty input");
        let c = rig.model.read_with(cx, |m, _| m.compose("repo", 10_000));
        assert_eq!(c.ids, std::slice::from_ref(&id));
        assert!(
            c.text.contains("Follow-up: also handle empty input"),
            "{}",
            c.text
        );
        assert_eq!(
            rig.model.read_with(cx, |m, _| m.notes()[0].kind.clone()),
            "Problem"
        );
        rig.model
            .update(cx, |m, cx| m.mark_sent(std::slice::from_ref(&id), 2, cx));
        rig.view.update(cx, |v, cx| v.resolve_note(&id, cx));
        assert_eq!(
            rig.model.read_with(cx, |m, _| m.notes()[0].status),
            Status::Resolved
        );
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    /// A reload carries an editor with text to the diff that replaces it.
    #[gpui::test]
    fn a_replacing_diff_keeps_the_text_typed_in_the_old_one(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-carry") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let r = range(&rig, cx, DiffSide::Modified, 2, 3);
        cx.update(|window, cx| rig.view.update(cx, |v, cx| v.start_note(&r, window, cx)));
        let editor = draft_editor(&rig, cx);
        cx.update(|window, cx| editor.update(cx, |e, cx| e.set_text("unfinished", window, cx)));
        let (root, model, old) = (rig.root.clone(), rig.model.clone(), rig.view.clone());
        let (next, cx) = cx.add_window_view(move |window, cx| {
            let mut v = FileView::diff(root.clone(), root.join("edit.txt"), window, cx);
            v.set_notes(model, cx);
            v.keep_note_draft_of(&old, window, cx);
            v
        });
        cx.run_until_parked();
        let seen = next.read_with(cx, |v, cx| {
            v.notes
                .as_ref()
                .and_then(|h| h.draft.as_ref())
                .map(|d| d.editor.read(cx).text(cx))
        });
        assert_eq!(seen.as_deref(), Some("unfinished"));
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }
}
