//! The review screen, after Tern: a modal over the window with the selected
//! file's diff on the left (Split or Unified) and the repository's changes on
//! the right (the same [`ChangesView`] as the Files sidebar: Unstaged and
//! Staged, stage, stash, commit). The composer's `±` button and
//! `/gentle:changes` open it; Esc or its ✕ closes it.

use crate::shared::button::ActionButton;
use std::path::{Path, PathBuf};

use gentle_core::review_notes::Side;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::files::{ChangesEvent, ChangesView, DiffChoices, FileView, FileViewEvent};
use crate::shared::note_editor::{self, NoteEditor, NoteEditorEvent};
use crate::shared::pane::CloseViewer;
use crate::shared::{language, ui};

mod notes;
pub(crate) mod notes_store;
mod send;

pub use notes::{NewNote, ReviewNotes, follows_default_kinds, kinds, set_kinds};
pub use send::{NotesToSend, SendMode, Target, deliver, inside, target};

/// What the workspace does for the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewEvent {
    /// The header's ✕.
    Close,
    /// "Open file" from a change's menu, or the diff's ✎ with the change's
    /// 1-based line (absolute path).
    OpenFile(PathBuf, Option<u32>),
    /// The header's Send or Insert: the workspace hands the prompt to an
    /// agent and then marks its notes sent through [`deliver`].
    SendNotes(NotesToSend),
}

/// The window width from which the notes control shows its label.
const NOTES_LABEL_MIN_WIDTH: f32 = 900.;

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
    /// Asking the follow-up of a note being reopened, not its text.
    reopen: bool,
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
    /// Whether an agent session is open to send to (the workspace says).
    agent_open: bool,
    _agent: Option<Subscription>,
    /// What the last send did, shown in the rail until the next one.
    sent_note: Option<String>,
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
            agent_open: false,
            _agent: None,
            sent_note: None,
            focus: cx.focus_handle(),
            _changes: None,
            _diff_events: Vec::new(),
            _notes: None,
            _root: root,
        }
    }

    /// A review of `root` on `notes`, without reading git or the app's data
    /// dir: for the workspace's tests.
    #[cfg(test)]
    pub(crate) fn with_notes_for_test(
        root: PathBuf,
        notes: Entity<ReviewNotes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut review = Self::new_in(None, root, None, window, cx);
        review._root = Task::ready(());
        review._notes = Some(cx.observe(&notes, |_, _, cx| cx.notify()));
        review.notes = Some(notes);
        review
    }

    /// Say whether an agent session is open: Send and Insert need one.
    pub fn set_agent_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.agent_open != open {
            self.agent_open = open;
            cx.notify();
        }
    }

    /// Follow whether `source` (the workspace) has an agent open: `probe`
    /// says so now and again each time `source` changes, so closing the
    /// agent's tab while reviewing turns Send and Insert off at once.
    pub fn follow_agent<T: 'static>(
        &mut self,
        source: &Entity<T>,
        open_now: bool,
        probe: impl Fn(&T) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        self.set_agent_open(open_now, cx);
        self._agent = Some(cx.observe(source, move |this, source, cx| {
            let open = probe(source.read(cx));
            this.set_agent_open(open, cx);
        }));
    }

    #[cfg(test)]
    pub(crate) fn send_blocker_for_test(&self, cx: &App) -> Option<&'static str> {
        self.send_blocker(cx)
    }

    #[cfg(test)]
    pub(crate) fn said(&self) -> Option<&str> {
        self.sent_note.as_deref()
    }

    /// Tell the reviewer something about the last send, in the rail.
    pub fn say(&mut self, text: String, cx: &mut Context<Self>) {
        self.sent_note = Some(text);
        cx.notify();
    }

    /// The prompt of the waiting notes; `None` when none waits.
    pub(crate) fn prepare_send(&self, mode: SendMode, cx: &App) -> Option<NotesToSend> {
        self.prepare_send_within(mode, gentle_core::review_notes::PROMPT_CAP, cx)
    }

    /// [`Self::prepare_send`] cutting the prompt at `cap` bytes.
    fn prepare_send_within(&self, mode: SendMode, cap: usize, cx: &App) -> Option<NotesToSend> {
        let notes = self.notes.as_ref()?.read(cx);
        let repo = notes
            .root()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| notes.root().display().to_string());
        let composed = notes.compose(&repo, cap);
        if composed.ids.is_empty() {
            return None;
        }
        Some(NotesToSend {
            mode,
            text: composed.text,
            ids: composed.ids,
            total: composed.total,
            batch: composed.batch,
            root: notes.root().to_path_buf(),
        })
    }

    /// Why Send and Insert are off, as the text key of their tooltip.
    fn send_blocker(&self, cx: &App) -> Option<&'static str> {
        let waiting = self
            .notes
            .as_ref()
            .is_some_and(|notes| notes.read(cx).sendable_count() > 0);
        if !waiting {
            Some("review_notes.send.nothing")
        } else if !self.agent_open {
            Some("review_notes.send.no_agent")
        } else {
            None
        }
    }

    /// Ask the workspace to hand the waiting notes to an agent.
    fn start_send(&mut self, mode: SendMode, cx: &mut Context<Self>) {
        self.start_send_within(mode, gentle_core::review_notes::PROMPT_CAP, cx);
    }

    /// [`Self::start_send`] cutting the prompt at `cap` bytes. When even the
    /// first waiting note does not fit, nothing is sent and the rail names it.
    fn start_send_within(&mut self, mode: SendMode, cap: usize, cx: &mut Context<Self>) {
        if self.send_blocker(cx).is_some() {
            return;
        }
        if let Some(send) = self.prepare_send_within(mode, cap, cx) {
            cx.emit(ReviewEvent::SendNotes(send));
            return;
        }
        let Some(notes) = self.notes.as_ref() else {
            return;
        };
        let first = gentle_core::review_notes::sendable(notes.read(cx).notes())
            .first()
            .map(|note| gentle_core::review_notes::location(note));
        if let Some(location) = first {
            let text =
                language::text(cx, "review_notes.send.too_long").replace("{note}", &location);
            self.say(text, cx);
        }
    }

    /// Copy the waiting notes as Markdown. They stay drafts: nothing was
    /// sent. False when none waits.
    fn copy_notes(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(send) = self.prepare_send(SendMode::Send, cx) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(send.text.clone()));
        self.sent_note = Some(self.outcome(&send, "review_notes.send.copied", cx));
        cx.notify();
        true
    }

    /// What a send, insert or copy of `send` did, for the rail: the notes
    /// that went, and how many did not fit the cap and stay drafts.
    fn outcome(&self, send: &NotesToSend, key: &'static str, cx: &App) -> String {
        let n = send.ids.len();
        let key = match (n, key) {
            (1, "review_notes.send.sent") => "review_notes.send.sent_one",
            (1, "review_notes.send.inserted") => "review_notes.send.inserted_one",
            (1, "review_notes.send.copied") => "review_notes.send.copied_one",
            _ => key,
        };
        let mut text = language::text(cx, key)
            .replace("{n}", &n.to_string())
            .replace("{batch}", &send.batch.to_string());
        if n < send.total {
            text.push(' ');
            text.push_str(
                &language::text(cx, "review_notes.send.fit")
                    .replace("{fit}", &n.to_string())
                    .replace("{total}", &send.total.to_string())
                    .replace("{rest}", &(send.total - n).to_string()),
            );
        }
        text
    }

    /// The agent has the prompt: its notes are Sent, and the rail says how
    /// many went and how many did not fit.
    pub fn notes_sent(&mut self, send: &NotesToSend, cx: &mut Context<Self>) {
        let Some(notes) = self.notes.clone() else {
            return;
        };
        notes.update(cx, |notes, cx| notes.mark_sent(&send.ids, send.batch, cx));
        self.sent_note = Some(self.outcome(send, "review_notes.send.sent", cx));
        cx.notify();
    }

    /// The prompt is in the agent's composer, not sent: the notes stay Drafts
    /// until the user sends it ([`Self::notes_sent`]); the rail says so.
    pub fn notes_inserted(&mut self, send: &NotesToSend, cx: &mut Context<Self>) {
        self.sent_note = Some(self.outcome(send, "review_notes.send.inserted", cx));
        cx.notify();
    }

    /// The rail's per-status counts, e.g. `Drafts 2 · Sent 1`; empty with no notes.
    fn rail_counts(&self, cx: &App) -> String {
        let Some(notes) = &self.notes else {
            return String::new();
        };
        let c = gentle_core::review_notes::status_counts(notes.read(cx).notes());
        [
            ("review_notes.count.draft", c.draft),
            ("review_notes.count.sent", c.sent),
            ("review_notes.count.reopened", c.reopened),
            ("review_notes.count.resolved", c.resolved),
            ("review_notes.count.outdated", c.outdated),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(key, n)| language::text(cx, key).replace("{n}", &n.to_string()))
        .collect::<Vec<_>>()
        .join(" · ")
    }

    /// The rail's title: `Notes · N`, N being every note (the total the status
    /// line summarizes), while the list below shows the review-level and
    /// outdated ones.
    fn rail_title(&self, cx: &App) -> String {
        let n = self
            .notes
            .as_ref()
            .map_or(0, |notes| notes.read(cx).notes().len());
        format!("{} · {n}", language::text(cx, "review_notes.rail.title"))
    }

    fn resolve_rail_note(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(notes) = &self.notes {
            notes.update(cx, |notes, cx| notes.resolve(id, cx));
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
        // The same file loaded again (its changes moved): what was typed in
        // the open note editor goes with it.
        let old = self
            .diff
            .clone()
            .filter(|diff| diff.read(cx).is_diff_of(&path));
        let diff = cx.new(|cx| {
            let mut diff = FileView::diff_with(root, path.clone(), choices, window, cx);
            // Another file's diff replaces this one when the list changes,
            // without asking about edits: no "Edit here" in the review.
            diff.set_edit_here(false);
            if let Some(notes) = notes {
                diff.set_notes(notes, cx);
                if let Some(old) = &old {
                    diff.keep_note_draft_of(old, window, cx);
                }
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

    /// A note's card in the rail, with the buttons its status allows.
    fn rail_card(
        note: &gentle_core::review_notes::Note,
        kinds: &[gentle_core::review_notes::NoteKind],
        view: WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let (edit, delete, resolve, reopen) = (view.clone(), view.clone(), view.clone(), view);
        let ids = (
            note.id.clone(),
            note.id.clone(),
            note.id.clone(),
            note.id.clone(),
        );
        let extras = note_editor::lifecycle_extras(
            note,
            note.path.is_some(),
            move |_, cx| {
                let _ = resolve.update(cx, |this, cx| this.resolve_rail_note(&ids.2, cx));
            },
            move |window, cx| {
                let _ = reopen.update(cx, |this, cx| this.open_rail_reopen(&ids.3, window, cx));
            },
        );
        note_editor::note_card_with(
            note,
            note_editor::color_of(kinds, &note.kind),
            cx,
            move |window, cx| {
                let _ = edit.update(cx, |this, cx| {
                    this.open_rail_editor(Some(&ids.0), window, cx)
                });
            },
            move |_, cx| {
                let _ = delete.update(cx, |this, cx| this.delete_rail_note(&ids.1, cx));
            },
            extras,
        )
    }

    /// The rail's Notes section: the notes on the whole review, the outdated
    /// ones of any file, how many are in each status, and the way to add one.
    fn render_rail(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notes = self.notes.clone()?;
        let kinds = kinds(cx);
        let saved: Vec<_> = notes.read(cx).review_notes().cloned().collect();
        let outdated: Vec<_> = notes.read(cx).outdated(None).cloned().collect();
        let hidden = self
            .rail_editor
            .as_ref()
            .filter(|e| !e.reopen)
            .and_then(|e| e.editing.clone());
        let view = cx.entity().downgrade();
        let card =
            |n: &gentle_core::review_notes::Note| Self::rail_card(n, &kinds, view.clone(), cx);
        let cards = saved
            .iter()
            .filter(|n| hidden.as_deref() != Some(n.id.as_str()))
            .map(card)
            .collect::<Vec<_>>();
        let old = outdated
            .iter()
            .filter(|n| hidden.as_deref() != Some(n.id.as_str()))
            .map(card)
            .collect::<Vec<_>>();
        let editor = self.rail_editor.as_ref().map(|e| e.editor.clone());
        let counts = self.rail_counts(cx);
        let title = self.rail_title(cx);
        let problem = notes
            .read(cx)
            .save_error()
            .map(|error| language::text(cx, "review_notes.save_failed").replace("{error}", error));
        let line = |text: String, color: Hsla| {
            div()
                .px_3()
                .pb_1()
                .min_w_0()
                .whitespace_normal()
                .text_size(rems(11. / 16.))
                .text_color(color)
                .child(text)
        };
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
                                .child(title),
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
                .when(!counts.is_empty(), |d| d.child(line(counts, ui::muted())))
                .children(problem.map(|text| line(text, ui::danger())))
                .children(self.sent_note.clone().map(|text| line(text, ui::muted())))
                .child(
                    v_flex()
                        .id("review-rail-notes")
                        .max_h(rems(16.))
                        .overflow_y_scroll()
                        .children(cards)
                        .when(!old.is_empty(), |d| {
                            d.child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .text_size(rems(12. / 16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::muted())
                                    .child(format!(
                                        "{} · {}",
                                        language::text(cx, "review_notes.rail.outdated"),
                                        old.len()
                                    )),
                            )
                            .children(old)
                        })
                        .children(editor),
                )
                .into_any_element(),
        )
    }

    /// The header's "N notes · Send to agent ▾": only when the review has
    /// notes. Its label goes first when the window is narrow; the button stays.
    fn render_notes_control(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.notes.as_ref()?.read(cx);
        if model.notes().is_empty() {
            return None;
        }
        let waiting = model.sendable_count();
        let blocker = self.send_blocker(cx);
        let wide = window.viewport_size().width >= px(NOTES_LABEL_MIN_WIDTH);
        let label = language::text(
            cx,
            if waiting == 1 {
                "review_notes.send.label_one"
            } else {
                "review_notes.send.label"
            },
        )
        .replace("{n}", &waiting.to_string());
        // The reason a send is off is said once, in the trigger's tooltip.
        let tooltip = blocker
            .map(|key| language::text(cx, key))
            .unwrap_or_else(|| language::text(cx, "review_notes.send.tooltip"));
        let mut button = ActionButton::new("review-notes-send")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::MessageSquare))
            .dropdown_caret(true)
            .tooltip(if wide {
                tooltip
            } else {
                format!("{label} · {tooltip}")
            })
            .debug_selector(|| "review-notes-send".to_string());
        if wide {
            button = button.label(label);
        }
        let texts = (
            language::text(cx, "review_notes.send.send"),
            language::text(cx, "review_notes.send.insert"),
            language::text(cx, "review_notes.send.copy"),
        );
        let view = cx.entity().downgrade();
        let off = blocker.is_some();
        let nothing = waiting == 0;
        Some(
            div()
                .flex_none()
                .child(button.dropdown_menu(move |menu, _, _| {
                    let (send, insert, copy) = (view.clone(), view.clone(), view.clone());
                    menu.item(PopupMenuItem::new(texts.0.clone()).disabled(off).on_click(
                        move |_, _, cx| {
                            let _ = send.update(cx, |this, cx| this.start_send(SendMode::Send, cx));
                        },
                    ))
                    .item(PopupMenuItem::new(texts.1.clone()).disabled(off).on_click(
                        move |_, _, cx| {
                            let _ =
                                insert.update(cx, |this, cx| this.start_send(SendMode::Insert, cx));
                        },
                    ))
                    .item(
                        PopupMenuItem::new(texts.2.clone())
                            .disabled(nothing)
                            .on_click(move |_, _, cx| {
                                let _ = copy.update(cx, |this, cx| {
                                    this.copy_notes(cx);
                                });
                            }),
                    )
                }))
                .into_any_element(),
        )
    }

    /// ↺ on a note in the rail: ask the follow-up the agent gets next time.
    fn open_rail_reopen(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes.clone() else {
            return;
        };
        let editor = cx.new(|cx| NoteEditor::follow_up("", window, cx));
        let id = id.to_string();
        let target = id.clone();
        let events = cx.subscribe_in(&editor, window, move |this, _, event, window, cx| {
            this.rail_editor = None;
            if let NoteEditorEvent::Save { text, .. } = event {
                let text = text.clone();
                notes.update(cx, |notes, cx| notes.reopen(&target, &text, cx));
            }
            window.focus(&this.focus, cx);
            cx.notify();
        });
        self.rail_editor = Some(RailEditor {
            editor,
            editing: Some(id),
            reopen: true,
            _events: events,
        });
        cx.notify();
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
            reopen: false,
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let notes_control = self.render_notes_control(window, cx);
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
            // The notes control yields its label before its button; ✕ and the
            // maximize toggle stay at any width, and the detail above yields.
            .children(notes_control)
            .child(
                div().flex_none().child(
                    ActionButton::new("review-maximize")
                        .debug_selector(|| "review-maximize".to_string())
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
                        .debug_selector(|| "review-close".to_string())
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

    /// A review of a plain folder with its own notes model in a temp data dir.
    struct Rig {
        view: gpui_kit::Entity<ReviewView>,
        model: gpui_kit::Entity<ReviewNotes>,
        dir: std::path::PathBuf,
        data: std::path::PathBuf,
    }

    fn send_rig<'a>(
        cx: &'a mut TestAppContext,
        name: &str,
    ) -> (Rig, &'a mut gpui_kit::VisualTestContext) {
        let dir = std::fs::canonicalize(scratch(name)).unwrap();
        let data = scratch(&format!("{name}-data"));
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            kinds_for_test(cx);
        });
        let model = cx.update(|cx| ReviewNotes::for_root_in(&dir, Some(data.clone()), cx));
        let root = dir.clone();
        let (view, window) =
            cx.add_window_view(move |window, cx| ReviewView::new_in(None, root, None, window, cx));
        window.run_until_parked();
        (
            Rig {
                view,
                model,
                dir,
                data,
            },
            window,
        )
    }

    fn note(rig: &Rig, cx: &mut gpui_kit::VisualTestContext, text: &str) -> String {
        rig.model.update(cx, |m, cx| {
            m.add(
                super::NewNote {
                    path: None,
                    side: gentle_core::review_notes::Side::Modified,
                    lines: None,
                    kind: "Problem".into(),
                    text: text.into(),
                    source: None,
                },
                cx,
            )
        })
    }

    fn statuses(
        rig: &Rig,
        cx: &gpui_kit::VisualTestContext,
    ) -> Vec<gentle_core::review_notes::Status> {
        rig.model
            .read_with(cx, |m, _| m.notes().iter().map(|n| n.status).collect())
    }

    /// Whether the card of note `id` was drawn.
    fn shown(cx: &mut gpui_kit::VisualTestContext, id: &str) -> bool {
        let selector: &'static str = Box::leak(format!("note-card-{id}").into_boxed_str());
        cx.debug_bounds(selector).is_some()
    }

    fn clean(rig: Rig) {
        let _ = std::fs::remove_dir_all(&rig.dir);
        let _ = std::fs::remove_dir_all(&rig.data);
    }

    /// S6: Send hands the composed prompt over and only then marks the notes
    /// Sent{batch}; a hand over that fails leaves them drafts.
    #[gpui::test]
    fn send_marks_the_notes_sent_only_after_the_agent_took_the_prompt(cx: &mut TestAppContext) {
        use gentle_core::review_notes::Status;
        let (rig, cx) = send_rig(cx, "send-ok");
        note(&rig, cx, "first");
        note(&rig, cx, "second");
        let send = rig
            .view
            .read_with(cx, |v, cx| v.prepare_send(super::SendMode::Send, cx))
            .expect("two notes wait");
        assert_eq!(
            (send.mode, send.batch, send.total),
            (super::SendMode::Send, 1, 2)
        );
        assert_eq!(send.ids.len(), 2);
        assert!(send.text.contains("1. [Problem] (review) — first"));
        assert!(send.text.contains("2. [Problem] (review) — second"));
        assert_eq!(send.root, rig.dir);
        let taken = cx.update(|_, cx| super::deliver(&rig.view, &send, false, cx));
        assert!(!taken);
        assert_eq!(statuses(&rig, cx), [Status::Draft, Status::Draft]);
        assert!(rig.view.read_with(cx, |v, _| v.sent_note.is_none()));
        let taken = cx.update(|_, cx| super::deliver(&rig.view, &send, true, cx));
        assert!(taken);
        assert_eq!(
            statuses(&rig, cx),
            [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
        );
        assert_eq!(
            rig.view
                .read_with(cx, |v, _| v.sent_note.clone())
                .as_deref(),
            Some("Sent 2 notes to the agent (batch 1).")
        );
        assert!(
            rig.view
                .read_with(cx, |v, cx| v.prepare_send(super::SendMode::Send, cx))
                .is_none(),
            "only drafts and reopened notes are sent"
        );
        clean(rig);
    }

    /// S6: Insert asks for the same prompt, in Insert mode, and says so.
    #[gpui::test]
    fn insert_leaves_the_notes_drafts_and_sending_the_prompt_marks_them(cx: &mut TestAppContext) {
        use gentle_core::review_notes::Status;
        let (rig, cx) = send_rig(cx, "send-insert");
        note(&rig, cx, "only");
        let send = rig
            .view
            .read_with(cx, |v, cx| v.prepare_send(super::SendMode::Insert, cx))
            .unwrap();
        assert_eq!(send.mode, super::SendMode::Insert);
        rig.view.update(cx, |v, cx| v.notes_inserted(&send, cx));
        assert_eq!(statuses(&rig, cx), [Status::Draft]);
        assert_eq!(
            rig.view
                .read_with(cx, |v, _| v.sent_note.clone())
                .as_deref(),
            Some(
                "Inserted 1 note into the agent's prompt. It is marked sent when you send \
the prompt."
            )
        );
        // CR-53: the notes of an inserted prompt are Sent once it is sent.
        cx.update(|_, cx| super::deliver(&rig.view, &send, true, cx));
        assert_eq!(statuses(&rig, cx), [Status::Sent { batch: 1 }]);
        assert_eq!(
            rig.view
                .read_with(cx, |v, _| v.sent_note.clone())
                .as_deref(),
            Some("Sent 1 note to the agent (batch 1).")
        );
        clean(rig);
    }

    /// S6: Copy as Markdown puts the prompt on the clipboard and leaves the
    /// notes as drafts.
    #[gpui::test]
    fn copy_puts_the_prompt_on_the_clipboard_and_keeps_the_notes_drafts(cx: &mut TestAppContext) {
        use gentle_core::review_notes::Status;
        let (rig, cx) = send_rig(cx, "send-copy");
        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()))
        });
        assert!(!rig.view.update(cx, |v, cx| v.copy_notes(cx)), "none waits");
        let on_clipboard = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(on_clipboard.as_deref(), Some("before"));
        note(&rig, cx, "copy me");
        assert!(rig.view.update(cx, |v, cx| v.copy_notes(cx)));
        let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(copied.contains("1. [Problem] (review) — copy me"));
        assert_eq!(statuses(&rig, cx), [Status::Draft]);
        assert_eq!(
            rig.view
                .read_with(cx, |v, _| v.sent_note.clone())
                .as_deref(),
            Some("Copied 1 note as Markdown.")
        );
        clean(rig);
    }

    /// S6: with no agent open Send and Insert are off, with the reason as the
    /// tooltip; with no waiting notes they are off too.
    #[gpui::test]
    fn send_is_blocked_without_an_agent_or_without_waiting_notes(cx: &mut TestAppContext) {
        let (rig, cx) = send_rig(cx, "send-blocked");
        let blocker = |rig: &Rig, cx: &gpui_kit::VisualTestContext| {
            rig.view.read_with(cx, |v, cx| v.send_blocker(cx))
        };
        assert_eq!(blocker(&rig, cx), Some("review_notes.send.nothing"));
        note(&rig, cx, "one");
        assert_eq!(blocker(&rig, cx), Some("review_notes.send.no_agent"));
        rig.view.update(cx, |v, cx| v.set_agent_open(true, cx));
        assert_eq!(blocker(&rig, cx), None);
        clean(rig);
    }

    /// S7: when the cap leaves notes out, only the fitted ones go, the dialog
    /// text says how many fit, and the rest stay drafts.
    #[gpui::test]
    fn a_cap_sends_the_fitted_notes_and_says_how_many_fit(cx: &mut TestAppContext) {
        use gentle_core::review_notes::Status;
        let (rig, cx) = send_rig(cx, "send-cap");
        for text in ["first note", "second note", "third note"] {
            note(&rig, cx, text);
        }
        let all = rig
            .view
            .read_with(cx, |v, cx| v.prepare_send(super::SendMode::Send, cx))
            .unwrap();
        let cap = all.text.len() - "\n\n3. [Problem] (review) — third note".len();
        let send = rig
            .view
            .read_with(cx, |v, cx| {
                v.prepare_send_within(super::SendMode::Send, cap, cx)
            })
            .unwrap();
        assert_eq!((send.ids.len(), send.total), (2, 3));
        cx.update(|_, cx| super::deliver(&rig.view, &send, true, cx));
        assert_eq!(
            statuses(&rig, cx),
            [
                Status::Sent { batch: 1 },
                Status::Sent { batch: 1 },
                Status::Draft
            ]
        );
        assert_eq!(
            rig.view
                .read_with(cx, |v, _| v.sent_note.clone())
                .as_deref(),
            Some(
                "Sent 2 notes to the agent (batch 1). Only 2 of 3 notes fit in one message. \
Those go now; the rest (1) stay as drafts."
            )
        );
        clean(rig);
    }

    /// S7: when even the first waiting note is over the cap, nothing is sent
    /// and the rail names the note; the notes are unchanged.
    #[gpui::test]
    fn a_first_note_over_the_cap_is_named_instead_of_failing_silently(cx: &mut TestAppContext) {
        use gentle_core::review_notes::Status;
        let (rig, cx) = send_rig(cx, "send-too-long");
        note(&rig, cx, "far too long for the cap");
        rig.view.update(cx, |v, cx| {
            v.set_agent_open(true, cx);
            v.start_send_within(super::SendMode::Send, 10, cx)
        });
        assert_eq!(statuses(&rig, cx), [Status::Draft]);
        assert_eq!(
            rig.view
                .read_with(cx, |v, _| v.sent_note.clone())
                .as_deref(),
            Some("The note (review) is too long to send in one message, so nothing was sent.")
        );
        clean(rig);
    }

    /// S8: the rail counts the notes per status.
    #[gpui::test]
    fn the_rail_counts_notes_per_status(cx: &mut TestAppContext) {
        let (rig, cx) = send_rig(cx, "rail-counts");
        assert_eq!(rig.view.read_with(cx, |v, cx| v.rail_counts(cx)), "");
        let a = note(&rig, cx, "a");
        let b = note(&rig, cx, "b");
        note(&rig, cx, "c");
        rig.model
            .update(cx, |m, cx| m.mark_sent(std::slice::from_ref(&a), 1, cx));
        rig.model.update(cx, |m, cx| m.resolve(&b, cx));
        assert_eq!(
            rig.view.read_with(cx, |v, cx| v.rail_counts(cx)),
            "Drafts 1 · Sent 1 · Resolved 1"
        );
        clean(rig);
    }

    /// The rail's title counts every note the status line summarizes, not
    /// only the review-level ones.
    #[gpui::test]
    fn the_rail_title_counts_all_notes_like_the_status_line(cx: &mut TestAppContext) {
        use gentle_core::review_notes::{LineRange, Side};
        let (rig, cx) = send_rig(cx, "rail-title");
        let file_note = |cx: &mut gpui_kit::VisualTestContext, text: &str| {
            rig.model.update(cx, |m, cx| {
                m.add(
                    super::NewNote {
                        path: Some("a.rs".into()),
                        side: Side::Modified,
                        lines: Some(LineRange { start: 1, end: 1 }),
                        kind: "Problem".into(),
                        text: text.into(),
                        source: Some("x\ny\n".into()),
                    },
                    cx,
                )
            })
        };
        let title = |rig: &Rig, cx: &mut gpui_kit::VisualTestContext| {
            rig.view.read_with(cx, |v, cx| v.rail_title(cx))
        };
        assert_eq!(title(&rig, cx), "Notes · 0");
        let a = file_note(cx, "a");
        file_note(cx, "b");
        assert_eq!(title(&rig, cx), "Notes · 2");
        assert_eq!(
            rig.view.read_with(cx, |v, cx| v.rail_counts(cx)),
            "Drafts 2"
        );
        // Mixed statuses: the title equals the sum of the counts shown.
        let r = note(&rig, cx, "review");
        rig.model
            .update(cx, |m, cx| m.mark_sent(std::slice::from_ref(&a), 1, cx));
        rig.model.update(cx, |m, cx| m.resolve(&r, cx));
        assert_eq!(
            rig.view.read_with(cx, |v, cx| v.rail_counts(cx)),
            "Drafts 1 · Sent 1 · Resolved 1"
        );
        assert_eq!(title(&rig, cx), "Notes · 3");
        clean(rig);
    }

    /// S8: the rail lists the outdated notes (with their file and text) and
    /// they can be resolved or deleted from there.
    #[gpui::test]
    fn the_rail_lists_outdated_notes_and_resolves_or_deletes_them(cx: &mut TestAppContext) {
        use gentle_core::review_notes::{LineRange, Status};
        let (rig, cx) = send_rig(cx, "rail-outdated");
        let add = |cx: &mut gpui_kit::VisualTestContext, text: &str| {
            rig.model.update(cx, |m, cx| {
                m.add(
                    super::NewNote {
                        path: Some("a.rs".into()),
                        side: gentle_core::review_notes::Side::Modified,
                        lines: Some(LineRange { start: 2, end: 2 }),
                        kind: "Problem".into(),
                        text: text.into(),
                        source: Some("x\ntarget\ny\n".into()),
                    },
                    cx,
                )
            })
        };
        let gone = add(cx, "lost line");
        let also = add(cx, "lost too");
        rig.model
            .update(cx, |m, cx| m.relocate_file("a.rs", "nothing alike\n", cx));
        assert!(statuses(&rig, cx).iter().all(|s| s.is_outdated()));
        rig.view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        for id in [&gone, &also] {
            assert!(shown(cx, id), "the rail shows outdated note {id}");
        }
        assert!(
            rig.view
                .read_with(cx, |v, cx| v.rail_counts(cx))
                .contains("Outdated 2")
        );
        rig.view.update(cx, |v, cx| v.resolve_rail_note(&gone, cx));
        let now = statuses(&rig, cx);
        assert_eq!(now[0], Status::Resolved);
        assert!(now[1].is_outdated());
        rig.view.update(cx, |v, cx| v.delete_rail_note(&also, cx));
        assert_eq!(statuses(&rig, cx), [Status::Resolved]);
        cx.run_until_parked();
        assert!(!shown(cx, &also));
        clean(rig);
    }

    /// S6: the trigger reads "N notes · Send to agent ▾": even with the label
    /// folded away (narrow window) the button keeps its chevron, so it is
    /// wider than the square icon-only button it was.
    #[gpui::test]
    fn notes_trigger_carries_the_dropdown_chevron(cx: &mut TestAppContext) {
        let (rig, cx) = send_rig(cx, "chevron");
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(500.), gpui_kit::px(600.)));
        note(&rig, cx, "one");
        rig.view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let b = cx.debug_bounds("review-notes-send").expect("trigger drawn");
        assert!(
            b.size.width > b.size.height,
            "icon + chevron, not a square icon: {:?}",
            b.size
        );
        assert!(cx.debug_bounds("review-close").is_some());
        assert!(cx.debug_bounds("review-maximize").is_some());
        clean(rig);
    }

    /// PRESERVE: with no notes the header is what it was: no notes control.
    #[gpui::test]
    fn without_notes_the_header_has_no_notes_control(cx: &mut TestAppContext) {
        let (rig, cx) = send_rig(cx, "no-notes");
        cx.run_until_parked();
        assert!(cx.debug_bounds("review-notes-send").is_none());
        assert!(cx.debug_bounds("review-close").is_some());
        assert!(cx.debug_bounds("review-maximize").is_some());
        note(&rig, cx, "one");
        rig.view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("review-notes-send").is_some());
        assert!(cx.debug_bounds("review-close").is_some());
        assert!(cx.debug_bounds("review-maximize").is_some());
        clean(rig);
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
