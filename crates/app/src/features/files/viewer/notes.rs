//! Review notes in a working-tree diff: the 💬 annotate toggle, the inline
//! editor and saved notes under their lines (the kit's annotations), the
//! gutter dots and soft backgrounds, and the file's own notes above the diff.
//! The notes themselves live in the shared [`ReviewNotes`] model.

use std::collections::BTreeMap;
use std::rc::Rc;

use gentle_core::review_notes::{Anchor, LineRange, Note, NoteKind, Side as NoteSide, patch_side};
use gpui_kit::component::diff::{
    DiffAnnotation, DiffDecoration, DiffGutterMarker, DiffLineRange, DiffSide,
};

use super::*;
use crate::features::review::{self, NewNote, ReviewNotes};
use crate::shared::note_editor::{self, NoteEditor, NoteEditorEvent};

/// A diff's link to the notes of its repository.
pub(super) struct NotesHook {
    model: Entity<ReviewNotes>,
    draft: Option<Draft>,
    _observe: Subscription,
}

impl NotesHook {
    pub(super) fn model(&self) -> &Entity<ReviewNotes> {
        &self.model
    }
}

/// The editor open in the diff, for a new note or an existing one.
struct Draft {
    /// `None` is a note on the whole file.
    target: Option<(DiffSide, LineRange)>,
    editing: Option<String>,
    editor: Entity<NoteEditor>,
    /// The lines the diff showed on the note's side, to anchor the note with
    /// (not the file as it is by the time the note is saved).
    source: Option<BTreeMap<u32, String>>,
    _events: Subscription,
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
    note_editor::note_card(
        note,
        color,
        cx,
        move |window, cx| {
            let _ = edit_view.update(cx, |this, cx| this.edit_note(&id, window, cx));
        },
        move |_, cx| {
            let _ = delete_view.update(cx, |this, cx| this.delete_note(&delete_id, cx));
        },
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
        self.notes = Some(NotesHook {
            model,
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
        if !on && let Some(hook) = &mut self.notes {
            hook.draft = None;
        }
        cx.notify();
    }

    /// The notes of this file, on lines or not.
    pub(super) fn note_count(&self, cx: &App) -> usize {
        match (&self.notes, &self.patch) {
            (Some(hook), Some(patch)) => hook.model.read(cx).count(&patch.rel),
            _ => 0,
        }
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
        self.open_editor(Some((side, lines)), None, None, "", window, cx);
    }

    /// The file's own note: its editor opens above the diff.
    pub(super) fn start_file_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotating() {
            self.open_editor(None, None, None, "", window, cx);
        }
    }

    pub(super) fn edit_note(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.notes.as_ref().and_then(|h| {
            h.model
                .read(cx)
                .notes()
                .iter()
                .find(|n| n.id == id)
                .cloned()
        }) else {
            return;
        };
        let target = note.lines.map(|lines| {
            let side = match note.side {
                NoteSide::Original => DiffSide::Original,
                NoteSide::Modified => DiffSide::Modified,
            };
            (side, lines)
        });
        self.open_editor(
            target,
            Some(note.id.clone()),
            Some(note.kind.clone()),
            &note.text,
            window,
            cx,
        );
    }

    fn open_editor(
        &mut self,
        target: Option<(DiffSide, LineRange)>,
        editing: Option<String>,
        kind: Option<String>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(_), true) = (self.patch.as_ref(), self.notes.is_some()) else {
            return;
        };
        let kinds = review::kinds(cx);
        let (kind, text) = (kind, text.to_string());
        let editor = cx.new(|cx| NoteEditor::new(kinds, kind.as_deref(), &text, window, cx));
        let events = cx.subscribe_in(&editor, window, |this, _, event, window, cx| {
            this.on_editor(event, window, cx)
        });
        // The anchor is taken from the patch this diff shows, on the side the
        // note is on.
        let source = target.and_then(|(side, _)| {
            let side = match side {
                DiffSide::Modified => NoteSide::Modified,
                DiffSide::Original => NoteSide::Original,
            };
            Some(patch_side(self.patch_text.as_deref()?, side))
        });
        if let Some(hook) = &mut self.notes {
            hook.draft = Some(Draft {
                target,
                editing,
                editor,
                source,
                _events: events,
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
            match draft.editing {
                Some(id) => model.update(cx, |m, cx| m.edit(&id, kind.clone(), text.clone(), cx)),
                None => {
                    let rel = self.patch.as_ref().map(|p| p.rel.clone());
                    let anchor = match (&draft.target, &draft.source) {
                        (Some((_, lines)), Some(source)) => Anchor::capture_from(source, *lines),
                        _ => Anchor::default(),
                    };
                    let new = NewNote {
                        path: rel,
                        side: match draft.target {
                            Some((DiffSide::Original, _)) => NoteSide::Original,
                            _ => NoteSide::Modified,
                        },
                        lines: draft.target.map(|(_, lines)| lines),
                        kind: kind.clone(),
                        text: text.clone(),
                        source: None,
                    };
                    model.update(cx, |m, cx| {
                        m.add_anchored(new, anchor, cx);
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
        let rel = self.patch.as_ref()?.rel.clone();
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
        let rel = &self.patch.as_ref()?.rel;
        let kinds = review::kinds(cx);
        let view = cx.entity().downgrade();
        let editing = hook.draft.as_ref().and_then(|d| d.editing.clone());
        let notes: Vec<Note> = hook.model.read(cx).file_notes(rel).cloned().collect();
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
    use crate::shared::note_editor::NoteEditor;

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
            set_kinds(kinds(), None, cx).unwrap();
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

    fn draft_editor(rig: &Rig, cx: &VisualTestContext) -> Entity<NoteEditor> {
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

    #[gpui::test]
    fn typing_right_after_opening_lands_in_the_input_and_tab_cycles_the_kind(
        cx: &mut TestAppContext,
    ) {
        let Some((rig, cx)) = rig(cx, "notes-keys") else {
            return;
        };
        cx.update(|_, cx| {
            crate::app::bind_keys_from(Default::default(), cx);
        });
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        let r = range(&rig, cx, DiffSide::Modified, 2, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        cx.run_until_parked();
        let editor = draft_editor(&rig, cx);
        cx.simulate_keystrokes("a b tab");
        assert_eq!(editor.read_with(cx, |e, cx| e.text(cx)), "ab", "no click");
        assert_eq!(editor.read_with(cx, |e, _| e.kind().to_string()), "Nit");
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(editor.read_with(cx, |e, _| e.kind().to_string()), "Problem");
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

    /// CR-39: the anchor is the text the diff showed, also when the file
    /// changed on disk after it loaded.
    #[gpui::test]
    fn the_anchor_comes_from_the_diff_shown_not_from_the_file_now(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-shown") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
        std::fs::write(rig.root.join("edit.txt"), "a x d\n").unwrap();
        let r = range(&rig, cx, DiffSide::Modified, 2, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        typed_save(&rig, cx, "why c?");
        let n = rig.model.read_with(cx, |m, _| m.notes()[0].clone());
        assert_eq!(n.anchor.lines, ["c"], "line 2 as the diff showed it");
        assert_eq!(n.anchor.before, ["a"]);
        assert_eq!(n.anchor.after, ["d"]);
        let _ = std::fs::remove_dir_all(&rig.root);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    /// CR-38: the diff shown in its own window takes the same notes (and the
    /// 💬 toggle that needs them), with an editor of its own.
    #[gpui::test]
    fn the_diff_in_its_own_window_shows_the_repositorys_notes(cx: &mut TestAppContext) {
        let Some((rig, cx)) = rig(cx, "notes-window") else {
            return;
        };
        rig.view.update(cx, |v, cx| v.set_annotate(true, cx));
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
        let r = range(&rig, cx, DiffSide::Modified, 2, 2);
        cx.update(|window, cx| {
            rig.view.update(cx, |v, cx| v.start_note(&r, window, cx));
        });
        assert!(has_draft(&rig, cx));
        let spec = rig.view.read_with(cx, |v, _| v.separate_diff());
        let (apart, cx) =
            cx.add_window_view(move |window, cx| FileView::separate_from(spec, window, cx));
        cx.run_until_parked();
        apart.read_with(cx, |v, cx| {
            assert!(v.offers_notes(), "the toggle is offered");
            assert!(v.annotating(), "the choice came along");
            assert_eq!(v.note_count(cx), 1, "the saved note shows");
            assert!(
                v.notes.as_ref().is_some_and(|h| h.draft.is_none()),
                "the open editor stays in the first pane"
            );
        });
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
}
