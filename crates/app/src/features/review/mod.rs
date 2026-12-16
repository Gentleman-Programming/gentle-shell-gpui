//! The review screen, after Tern: a modal over the window with the selected
//! file's diff on the left (Split or Unified) and the repository's changes on
//! the right (the same [`ChangesView`] as the Files sidebar: Unstaged and
//! Staged, stage, stash, commit). The composer's `±` button and
//! `/gentle:changes` open it; Esc or its ✕ closes it.

use crate::shared::button::ActionButton;
use std::path::{Path, PathBuf};

use gentle_core::review_notes::Side;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::features::files::{ChangesEvent, ChangesView, DiffChoices, FileView, FileViewEvent};
use crate::shared::note_editor::{self, NoteEditor, NoteEditorEvent};
use crate::shared::pane::CloseViewer;
use crate::shared::{language, ui};

mod notes;
pub(crate) mod notes_store;

pub use notes::{NewNote, ReviewNotes, follows_default_kinds, kinds, set_kinds};

/// What the workspace does for the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewEvent {
    /// The header's ✕.
    Close,
    /// "Open file" from a change's menu, or the diff's ✎ with the change's
    /// 1-based line (absolute path).
    OpenFile(PathBuf, Option<u32>),
}

/// The `reviewMaximized` key of the app's `settings.json`.
const MAXIMIZED_KEY: &str = "reviewMaximized";

/// The saved Maximize choice; anything else, or no file, is restored.
fn read_maximized(path: Option<&Path>) -> bool {
    path.and_then(|path| crate::shared::themes::read_key(path, MAXIMIZED_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// The editor of the rail's Notes section.
struct RailEditor {
    editor: Entity<NoteEditor>,
    editing: Option<String>,
    _events: Subscription,
}

pub struct ReviewView {
    /// Fills the window instead of the usual frame; kept in `settings_path`.
    maximized: bool,
    /// The app's `settings.json` (`None` when the system has no data dir).
    settings_path: Option<PathBuf>,
    /// The repository's top level (or the folder, outside one); the folder
    /// until git has named the top level.
    root: PathBuf,
    /// The folder it was opened for, to tell a repeated open apart without
    /// asking git again.
    opened: PathBuf,
    /// `None` until the repository's top level is known (see
    /// [`ReviewView::new`]).
    changes: Option<Entity<ChangesView>>,
    /// The file to show first, instead of the list's first, until it is used.
    select: Option<PathBuf>,
    diff: Option<Entity<FileView>>,
    /// The file `diff` shows; cleared to reload it when the changes move.
    shown: Option<PathBuf>,
    /// The repository's review notes, shared with the diffs and the list.
    notes: Option<Entity<ReviewNotes>>,
    /// The rail's open editor, for a note on the whole review.
    rail_editor: Option<RailEditor>,
    focus: FocusHandle,
    _changes: Option<Subscription>,
    /// The ✎ of the shown diff, and of any earlier diff still alive (a
    /// separate window keeps one): each opens the file like the list's menu.
    _diff_events: Vec<(WeakEntity<FileView>, Subscription)>,
    _notes: Option<Subscription>,
    /// Finds the top level; dropped (cancelled) with the review.
    _root: Task<()>,
}

impl EventEmitter<ReviewEvent> for ReviewView {}

impl Focusable for ReviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReviewView {
    /// The folder this review was opened for (not its repository root).
    pub fn opened(&self) -> &PathBuf {
        &self.opened
    }

    #[cfg(all(test, unix))]
    pub(crate) fn shown_diff(&self) -> Option<&std::path::Path> {
        self.diff.as_ref()?;
        self.shown.as_deref()
    }

    /// The review of the repository `cwd` is in, showing the first changed
    /// file's diff once its status is read. It opens at once: git names the
    /// repository's top level in the background, and the changes list comes
    /// with it. `select`'s diff is shown first instead of the first file's,
    /// when given.
    pub fn new(
        cwd: PathBuf,
        select: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_in(crate::shared::themes::store_path(), cwd, select, window, cx)
    }

    /// [`ReviewView::new`] keeping its Maximize choice in `settings_path`.
    fn new_in(
        settings_path: Option<PathBuf>,
        cwd: PathBuf,
        select: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let folder = cwd.clone();
        let root = cx.spawn_in(window, async move |this, cx| {
            let root = cx
                .background_executor()
                .spawn(async move {
                    crate::features::git::toplevel(&crate::features::git::Folder::here(&folder))
                        .map_or(folder, |top| top.to_path_buf())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.attach(root, window, cx));
        });
        Self {
            maximized: read_maximized(settings_path.as_deref()),
            settings_path,
            root: cwd.clone(),
            opened: cwd,
            changes: None,
            select,
            diff: None,
            shown: None,
            notes: None,
            rail_editor: None,
            focus: cx.focus_handle(),
            _changes: None,
            _diff_events: Vec::new(),
            _notes: None,
            _root: root,
        }
    }

    /// Whether the review fills the whole window.
    pub fn maximized(&self) -> bool {
        self.maximized
    }

    #[cfg(test)]
    pub(crate) fn set_maximized_for_test(&mut self, maximized: bool) {
        self.maximized = maximized;
    }

    /// Maximize or restore, and keep the choice for the next opening.
    fn toggle_maximized(&mut self, cx: &mut Context<Self>) {
        self.maximized = !self.maximized;
        if let Some(path) = &self.settings_path
            && let Err(err) = crate::shared::themes::write_key(
                path,
                MAXIMIZED_KEY,
                serde_json::Value::Bool(self.maximized),
            )
        {
            eprintln!("gentle-shell-gpui: could not save the review size: {err}");
        }
        cx.notify();
    }

    /// The changes list of the repository at `root`, now that git named it.
    fn attach(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let notes = ReviewNotes::for_root(&root, cx);
        let changes = cx.new(|cx| {
            let mut changes = ChangesView::new(root.clone(), window, cx);
            changes.set_notes(notes.clone(), cx);
            changes
        });
        self._notes = Some(cx.observe(&notes, |_, _, cx| cx.notify()));
        self.notes = Some(notes);
        let subscription = cx.subscribe_in(
            &changes,
            window,
            |this, changes, event: &ChangesEvent, window, cx| match event {
                ChangesEvent::OpenDiff(path) => {
                    // The first diff the list opens by itself gives way to
                    // the file asked for.
                    // A requested file the list no longer holds (restored
                    // to HEAD meanwhile) keeps the list's own pick.
                    let wanted = this.select.take();
                    let path = wanted
                        .filter(|wanted| changes.update(cx, |c, cx| c.select_path(wanted, cx)))
                        .unwrap_or_else(|| {
                            changes.update(cx, |c, cx| c.select_path(path, cx));
                            path.clone()
                        });
                    this.show_diff(path, window, cx)
                }
                ChangesEvent::OpenFile(path) => cx.emit(ReviewEvent::OpenFile(path.clone(), None)),
                // Files came or went (a commit, a discard, an edit): show
                // the selected file's diff afresh, else the first one's.
                ChangesEvent::Changed => {
                    this.shown = None;
                    if changes.read(cx).change_count() == 0 {
                        this.diff = None;
                    } else {
                        changes.update(cx, |changes, cx| changes.open_diff(cx));
                    }
                    // The header counts the files.
                    cx.notify();
                }
                // The review's list leaves `offers_stashes` off.
                ChangesEvent::ShowStashes => {}
            },
        );
        // The initial status update emits Changed and opens its first diff.
        // Pre-queueing another open here would replace a requested selection.
        self.root = root;
        self.changes = Some(changes);
        self._changes = Some(subscription);
        cx.notify();
    }

    /// Swap in `path`'s diff, in the mode the last one had (Unified at
    /// first: the review's half of the window is too narrow for two sides
    /// of real code; Split wraps each side to fit).
    fn show_diff(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.as_ref() == Some(&path) {
            return;
        }
        let choices = self
            .diff
            .as_ref()
            .map_or_else(DiffChoices::default, |diff| diff.read(cx).choices());
        let root = self.root.clone();
        let notes = self.notes.clone();
        let diff = cx.new(|cx| {
            let mut diff = FileView::diff_with(root, path.clone(), choices, window, cx);
            // Another file's diff replaces this one when the list changes,
            // without asking about edits: no "Edit here" in the review.
            diff.set_edit_here(false);
            if let Some(notes) = notes {
                diff.set_notes(notes, cx);
            }
            diff
        });
        let events = cx.subscribe(&diff, |_, _, event: &FileViewEvent, cx| {
            let FileViewEvent::OpenAt { path, line } = event;
            cx.emit(ReviewEvent::OpenFile(path.clone(), Some(*line)));
        });
        self._diff_events.push((diff.downgrade(), events));
        self.diff = Some(diff);
        // Keep the route of a diff only while something still shows it.
        self._diff_events
            .retain(|(diff, _)| diff.upgrade().is_some());
        self.shown = Some(path);
        cx.notify();
    }

    /// The diff header's ✕ closes the diff, leaving the list.
    fn on_close_viewer(&mut self, action: &CloseViewer, _: &mut Window, cx: &mut Context<Self>) {
        if self
            .diff
            .as_ref()
            .is_none_or(|diff| diff.entity_id() != action.pane)
        {
            cx.propagate();
            return;
        }
        self.diff = None;
        self.shown = None;
        cx.notify();
    }

    /// The rail's Notes section: the notes on the whole review, and the way
    /// to add one.
    fn render_rail(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notes = self.notes.clone()?;
        let kinds = kinds(cx);
        let view = cx.entity().downgrade();
        let saved: Vec<_> = notes.read(cx).review_notes().cloned().collect();
        let editing = self.rail_editor.as_ref().and_then(|e| e.editing.clone());
        let cards = saved
            .iter()
            .filter(|n| editing.as_deref() != Some(n.id.as_str()))
            .map(|n| {
                let (edit, delete) = (view.clone(), view.clone());
                let (edit_id, delete_id) = (n.id.clone(), n.id.clone());
                note_editor::note_card(
                    n,
                    note_editor::color_of(&kinds, &n.kind),
                    cx,
                    move |window, cx| {
                        let _ = edit.update(cx, |this, cx| {
                            this.open_rail_editor(Some(&edit_id), window, cx)
                        });
                    },
                    move |_, cx| {
                        let _ = delete.update(cx, |this, cx| this.delete_rail_note(&delete_id, cx));
                    },
                )
            })
            .collect::<Vec<_>>();
        let editor = self.rail_editor.as_ref().map(|e| e.editor.clone());
        Some(
            v_flex()
                .flex_none()
                .w_full()
                .child(
                    h_flex()
                        .px_3()
                        .py_1p5()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(12. / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::muted())
                                .child(format!(
                                    "{} · {}",
                                    language::text(cx, "review_notes.rail.title"),
                                    saved.len()
                                )),
                        )
                        .child(
                            ActionButton::new("review-note-add")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Plus))
                                .tooltip(language::text(cx, "review_notes.rail.add"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_rail_editor(None, window, cx)
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .id("review-rail-notes")
                        .max_h(rems(16.))
                        .overflow_y_scroll()
                        .children(cards)
                        .children(editor),
                )
                .into_any_element(),
        )
    }

    /// Open the rail's editor for a new note on the review, or for `id`.
    fn open_rail_editor(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes.clone() else {
            return;
        };
        let existing =
            id.and_then(|id| notes.read(cx).notes().iter().find(|n| n.id == id).cloned());
        let kinds = kinds(cx);
        let editor = cx.new(|cx| {
            NoteEditor::new(
                kinds,
                existing.as_ref().map(|n| n.kind.as_str()),
                existing.as_ref().map_or("", |n| n.text.as_str()),
                window,
                cx,
            )
        });
        let editing = existing.map(|n| n.id);
        let target = editing.clone();
        let events = cx.subscribe_in(&editor, window, move |this, _, event, window, cx| {
            this.rail_editor = None;
            if let NoteEditorEvent::Save { kind, text } = event {
                let (kind, text) = (kind.clone(), text.clone());
                notes.update(cx, |notes, cx| match &target {
                    Some(id) => notes.edit(id, kind, text, cx),
                    None => {
                        notes.add(
                            NewNote {
                                path: None,
                                side: Side::Modified,
                                lines: None,
                                kind,
                                text,
                                source: None,
                            },
                            cx,
                        );
                    }
                });
            }
            window.focus(&this.focus, cx);
            cx.notify();
        });
        self.rail_editor = Some(RailEditor {
            editor,
            editing,
            _events: events,
        });
        cx.notify();
    }

    fn delete_rail_note(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(notes) = &self.notes {
            notes.update(cx, |notes, cx| notes.delete(id, cx));
        }
    }

    fn render_empty(&self, cx: &App) -> Div {
        let text = match &self.changes {
            // As the changes list says until its first read.
            None => language::text(cx, "review.empty.reading"),
            Some(changes) if changes.read(cx).change_count() == 0 => {
                language::text(cx, "review.empty.clean")
            }
            Some(_) => language::text(cx, "review.empty.choose"),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(Icon::new(IconName::Diff).text_color(ui::faint()))
            .child(
                div()
                    .text_size(rems(13. / 16.))
                    .text_color(ui::muted())
                    .child(text),
            )
    }
}

impl Render for ReviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("ReviewView");
        let diff = match &self.diff {
            Some(diff) => diff.clone().into_any_element(),
            None => self.render_empty(cx).into_any_element(),
        };
        let files = self
            .changes
            .as_ref()
            .map_or(0, |changes| changes.read(cx).change_count());
        let repo = self
            .root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string());
        let detail = match files {
            0 => repo,
            1 => format!("1 {} · {repo}", language::text(cx, "review.changed.one")),
            n => format!(
                "{n} {} · {repo}",
                language::text(cx, "review.changed.other")
            ),
        };
        let rail = self.render_rail(cx);
        let title = language::text(cx, "review.title");
        let close_tooltip = language::text(cx, "review.close_tooltip");
        let maximized = self.maximized;
        let toggle_tooltip = language::text(
            cx,
            if maximized {
                "review.restore_tooltip"
            } else {
                "review.maximize_tooltip"
            },
        );
        let header = ui::screen_header()
            .child(Icon::new(IconName::Diff).small().text_color(ui::muted()))
            .child(
                div()
                    .flex_shrink_0()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(detail),
            )
            // Both stay at any width: the detail above is what yields.
            .child(
                div().flex_none().child(
                    ActionButton::new("review-maximize")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(if maximized {
                            IconName::Minimize2
                        } else {
                            IconName::Maximize2
                        }))
                        .tooltip(toggle_tooltip)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_maximized(cx))),
                ),
            )
            .child(
                div().flex_none().child(
                    ActionButton::new("review-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .tooltip(close_tooltip)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ReviewEvent::Close))),
                ),
            );
        // No line between the columns: the list sits on its own surface,
        // kept off the panel's edges.
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(diff),
            )
            .child(
                div()
                    .flex_none()
                    .w(rems(380. / 16.))
                    // A narrow window keeps most of its width for the diff.
                    .max_w(relative(0.45))
                    .h_full()
                    .py_2()
                    .pr_2()
                    .child(
                        div()
                            .size_full()
                            .rounded_xl()
                            .bg(ui::surface())
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .children(rail)
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .children(self.changes.clone()),
                            ),
                    ),
            );
        let (backdrop, panel) = if maximized {
            ui::workspace_screen_maximized()
        } else {
            let (backdrop, panel) = ui::workspace_screen(None);
            // Wider than the other screens: a diff needs the room more than
            // a form does, side by side above all.
            (backdrop, panel.max_w(rems(1800. / 16.)))
        };
        backdrop.occlude().child(ui::pop_in(
            "review-screen",
            panel
                .track_focus(&self.focus)
                .on_action(cx.listener(Self::on_close_viewer))
                .child(header)
                .child(body),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{MAXIMIZED_KEY, ReviewNotes, ReviewView, read_maximized};
    use gpui_kit::{AppContext as _, TestAppContext};

    /// Reopening the review from a diff's pencil shows the file asked for,
    /// not the list's first change.
    #[gpui::test]
    fn reopening_review_keeps_the_requested_second_file(cx: &mut TestAppContext) {
        let Some(folder) = crate::features::git::tests::stat_dirty_repo("review-return") else {
            return;
        };
        let dir = std::fs::canonicalize(folder.path()).unwrap();
        let wanted = dir.join("new.txt");
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let (root, selected) = (dir.clone(), wanted.clone());
        let (view, window) =
            cx.add_window_view(move |window, cx| ReviewView::new(root, Some(selected), window, cx));
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        window.update(|_, cx| {
            view.update(cx, |review, cx| {
                let changes = review.changes.as_ref().expect("review list attached");
                changes.update(cx, |changes, cx| {
                    changes.show_worktree(crate::features::git::Folder::here(&dir), false, cx)
                });
            });
        });
        window.run_until_parked();
        view.read_with(window, |review, cx| {
            assert!(
                review
                    .changes
                    .as_ref()
                    .is_some_and(|list| list.read(cx).change_count() >= 2)
            );
            assert_eq!(review.shown.as_ref(), Some(&wanted));
        });
        drop(view);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A requested file that is no longer changed gives way to the list's
    /// own first change, selection and diff alike.
    #[gpui::test]
    fn reopening_review_for_an_unchanged_file_shows_the_listed_one(cx: &mut TestAppContext) {
        let Some(folder) = crate::features::git::tests::stat_dirty_repo("review-gone") else {
            return;
        };
        let dir = std::fs::canonicalize(folder.path()).unwrap();
        let root = dir.clone();
        let gone = dir.join("restored.txt");
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let (view, window) =
            cx.add_window_view(move |window, cx| ReviewView::new(root, Some(gone), window, cx));
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        window.update(|_, cx| {
            view.update(cx, |review, cx| {
                review.changes.as_ref().unwrap().update(cx, |changes, cx| {
                    changes.show_worktree(crate::features::git::Folder::here(&dir), false, cx)
                });
            });
        });
        window.run_until_parked();
        view.read_with(window, |review, _| {
            assert_eq!(review.shown.as_ref(), Some(&dir.join("edit.txt")));
        });
        drop(view);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Without a requested file, the review still opens on the first change.
    #[gpui::test]
    fn opening_review_without_selection_still_shows_first_change(cx: &mut TestAppContext) {
        let Some(folder) = crate::features::git::tests::stat_dirty_repo("review-first") else {
            return;
        };
        let dir = std::fs::canonicalize(folder.path()).unwrap();
        let root = dir.clone();
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| ReviewView::new(root, None, window, cx));
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        window.update(|_, cx| {
            view.update(cx, |review, cx| {
                review.changes.as_ref().unwrap().update(cx, |changes, cx| {
                    changes.show_worktree(crate::features::git::Folder::here(&dir), false, cx)
                });
            });
        });
        window.run_until_parked();
        view.read_with(window, |review, cx| {
            assert!(review.changes.as_ref().unwrap().read(cx).change_count() >= 2);
            assert_eq!(review.shown.as_ref(), Some(&dir.join("edit.txt")));
        });
        drop(view);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// S8: opening the review asks git nothing on the UI thread: it opens on
    /// the folder at once and finds the repository's top level in the
    /// background, the changes list with it.
    #[gpui::test]
    fn the_review_finds_its_repository_off_the_ui_thread(cx: &mut TestAppContext) {
        if pi_rpc::command("git").arg("--version").output().is_err() {
            return;
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let dir = std::env::temp_dir().join(format!(
            "gentle-review-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sub = dir.join("crates").join("app");
        std::fs::create_dir_all(&sub).unwrap();
        crate::features::git::run(
            &crate::features::git::Folder::here(&dir),
            &["init", "-q", "-b", "main"],
        )
        .unwrap();
        let top = std::fs::canonicalize(&dir).unwrap();

        let cx = cx.add_empty_window();
        let view =
            cx.update(|window, cx| cx.new(|cx| ReviewView::new(sub.clone(), None, window, cx)));
        view.read_with(cx, |view, _| {
            assert_eq!(view.opened(), &sub);
            assert_eq!(view.root, sub, "no git read before the UI thread returns");
            assert!(view.changes.is_none(), "the list waits for the top level");
        });

        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.opened(),
                &sub,
                "a repeated open still matches the folder"
            );
            assert_eq!(std::fs::canonicalize(&view.root).unwrap(), top);
            assert!(view.changes.is_some(), "the list came with it");
        });
        drop(view);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S5: the rail's Notes section takes a note on the whole review (no path,
    /// no lines), keeps it, lets it be edited and deleted, and the shown diff
    /// shares the same notes.
    #[gpui::test]
    fn the_rail_takes_review_notes_and_the_diff_shares_them(cx: &mut TestAppContext) {
        let Some(folder) = crate::features::git::tests::stat_dirty_repo("review-rail") else {
            return;
        };
        let dir = std::fs::canonicalize(folder.path()).unwrap();
        let data = std::env::temp_dir().join(format!("gs-review-rail-{}", std::process::id()));
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            kinds_for_test(cx);
        });
        let model = cx.update(|cx| ReviewNotes::for_root_in(&dir, Some(data.clone()), cx));
        let root = dir.clone();
        let (view, window) =
            cx.add_window_view(move |window, cx| ReviewView::new(root, None, window, cx));
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        view.update(window, |review, cx| {
            let changes = review.changes.as_ref().unwrap();
            changes.update(cx, |changes, cx| {
                changes.show_worktree(crate::features::git::Folder::here(&dir), false, cx)
            });
        });
        window.run_until_parked();
        view.read_with(window, |review, cx| {
            let diff = review.diff.as_ref().expect("a diff is shown");
            assert!(
                diff.read(cx).offers_notes(),
                "the review's diff takes notes"
            );
        });

        window.update(|window, cx| {
            view.update(cx, |review, cx| review.open_rail_editor(None, window, cx))
        });
        let editor = view.read_with(window, |r, _| {
            r.rail_editor.as_ref().unwrap().editor.clone()
        });
        window.update(|window, cx| {
            editor.update(cx, |e, cx| e.set_text("overall: split it", window, cx))
        });
        editor.update(window, |e, cx| e.save(cx));
        let notes = model.read_with(window, |m, _| m.notes().to_vec());
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].path.clone(), notes[0].lines), (None, None));
        assert_eq!(notes[0].text, "overall: split it");
        assert!(view.read_with(window, |r, _| r.rail_editor.is_none()));
        assert_eq!(
            super::notes_store::load_in(&data, &dir),
            notes,
            "kept in the data dir"
        );

        window.update(|window, cx| {
            view.update(cx, |r, cx| {
                r.open_rail_editor(Some(&notes[0].id), window, cx)
            })
        });
        let editor = view.read_with(window, |r, _| {
            r.rail_editor.as_ref().unwrap().editor.clone()
        });
        window.update(|window, cx| editor.update(cx, |e, cx| e.set_text("changed", window, cx)));
        editor.update(window, |e, cx| e.save(cx));
        assert_eq!(
            model.read_with(window, |m, _| m.notes()[0].text.clone()),
            "changed"
        );
        view.update(window, |r, cx| r.delete_rail_note(&notes[0].id, cx));
        assert!(model.read_with(window, |m, _| m.notes().is_empty()));
        drop(view);
        let _ = std::fs::remove_dir_all(&data);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn kinds_for_test(cx: &mut gpui_kit::App) {
        crate::features::review::set_kinds(
            gentle_core::review_notes::default_kinds(["Problem", "Suggestion", "Question", "Nit"]),
            None,
            cx,
        )
        .unwrap();
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-review-max-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// S1/S2: the toggle flips the state, the choice is in `settings.json`
    /// beside its other keys, and the next opening (a new view) reads it.
    #[gpui::test]
    fn maximize_toggles_and_is_remembered_across_openings(cx: &mut TestAppContext) {
        let dir = scratch("toggle");
        let settings = dir.join("settings.json");
        std::fs::write(&settings, "{\"theme\": \"X\"}").unwrap();
        cx.update(gpui_kit::init);
        let cx = cx.add_empty_window();
        let open = |cx: &mut gpui_kit::VisualTestContext| {
            let (path, folder) = (settings.clone(), dir.clone());
            cx.update(|window, cx| {
                cx.new(|cx| ReviewView::new_in(Some(path), folder, None, window, cx))
            })
        };
        let first = open(cx);
        first.read_with(cx, |view, _| {
            assert!(!view.maximized(), "restored at first")
        });
        first.update(cx, |view, cx| view.toggle_maximized(cx));
        first.read_with(cx, |view, _| assert!(view.maximized()));
        assert!(read_maximized(Some(&settings)));
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(saved[MAXIMIZED_KEY], true);
        assert_eq!(saved["theme"], "X", "other keys are kept");

        let second = open(cx);
        second.read_with(cx, |view, _| assert!(view.maximized(), "kept on reopening"));
        second.update(cx, |view, cx| view.toggle_maximized(cx));
        second.read_with(cx, |view, _| assert!(!view.maximized()));
        assert!(!read_maximized(Some(&settings)));
        let third = open(cx);
        third.read_with(cx, |view, _| assert!(!view.maximized(), "restore kept too"));
        drop((first, second, third));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A missing, unreadable or non-boolean value reads as restored.
    #[test]
    fn a_missing_or_odd_saved_value_is_restored() {
        let dir = scratch("odd");
        let settings = dir.join("settings.json");
        assert!(!read_maximized(None));
        assert!(!read_maximized(Some(&settings)));
        std::fs::write(&settings, "{\"reviewMaximized\": \"yes\"}").unwrap();
        assert!(!read_maximized(Some(&settings)));
        std::fs::write(&settings, "not json").unwrap();
        assert!(!read_maximized(Some(&settings)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A diff kept alive past the review's selection (a separate window
    /// holds it) still opens its file through the review: its ✎ must not
    /// go quiet when another file is selected.
    #[gpui::test]
    fn a_kept_diff_still_opens_its_file_after_another_is_selected(cx: &mut TestAppContext) {
        use super::{ReviewEvent, ReviewView};
        use crate::features::files::FileViewEvent;
        let Some(dir) = crate::features::git::tests::stat_dirty_repo("review-kept-diff") else {
            return;
        };
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let cx = cx.add_empty_window();
        let root = dir.path().to_path_buf();
        let view =
            cx.update(|window, cx| cx.new(|cx| ReviewView::new(root.clone(), None, window, cx)));
        let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = heard.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ReviewEvent, _| {
                log.borrow_mut().push(event.clone())
            })
        });
        let (first, other) = (dir.join("edit.txt"), dir.join("new.txt"));
        view.update_in(cx, |view, window, cx| view.show_diff(first, window, cx));
        let kept = view.read_with(cx, |view, _| view.diff.clone().unwrap());
        view.update_in(cx, |view, window, cx| view.show_diff(other, window, cx));
        let path = dir.join("edit.txt");
        kept.update(cx, |_, cx| {
            cx.emit(FileViewEvent::OpenAt {
                path: path.clone(),
                line: 2,
            })
        });
        assert_eq!(
            *heard.borrow(),
            vec![ReviewEvent::OpenFile(path, Some(2))],
            "the kept diff's pencil must still reach the review"
        );
        drop(kept);
        let _ = std::fs::remove_dir_all(dir.path());
    }
}
