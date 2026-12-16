//! "Edit here": a workspace diff as two editors side by side, HEAD read-only
//! on the left and the Local file editable on the right, each with a
//! background on the lines that changed. Typing recomputes the changes (off
//! the UI thread, `git diff --no-index` over HEAD's text and the buffer), so
//! the count, ↑ / ↓, the stripe and the bands follow. Saving is the file
//! editor's own (`Editing`).
//!
//! A child of `viewer` so it works on `FileView`'s own state; the pure rules live in `gentle_core::diff_changes`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use gentle_core::diff_changes::{self, Change, Kind, Pane, ScrollMirror, Side};
use gentle_core::preview;
use gpui_kit::component::input::{
    Editor, EditorState, InputEvent, Position, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle,
};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Selectable as _, WindowExt as _, h_flex};
use gpui_kit::*;

use super::{
    Body, Detail, Editing, FileView, Highlight, Notice, Save, content_language, fits, next_session,
    read, read_text, stamp_of,
};
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

/// How long typing pauses before the changes are computed again.
const RECOMPUTE_DEBOUNCE: Duration = Duration::from_millis(300);
/// How strongly a changed line's background shows.
const BAND_ALPHA: f32 = 0.16;

/// The two editors and what keeps them in step.
pub(super) struct Compare {
    head: Entity<EditorState>,
    pub(super) local: Entity<EditorState>,
    head_text: Arc<str>,
    head_bands: RangeDecorationCollection,
    local_bands: RangeDecorationCollection,
    mirror: ScrollMirror,
    /// The pending recompute: replacing it cancels the one before.
    recompute: Task<()>,
    /// Save, then go back to the diff (the leave dialog's Save).
    leave_on_save: bool,
    /// Discard was chosen while a write was running: go back to the diff
    /// when it settles, never before.
    leave_when_settled: bool,
    _scroll: [Subscription; 2],
}

/// The background of a changed line, by what happened to it.
fn band_color(kind: Kind) -> Hsla {
    match kind {
        Kind::Added => ui::success(),
        Kind::Removed => ui::danger(),
        Kind::Modified => ui::info(),
    }
    .opacity(BAND_ALPHA)
}

/// The changes between `head` and `buffer`: `git diff --no-index` over two
/// temporary files (named uniquely, removed afterwards), with `args` (the
/// ignore options) added. Identical texts are not even diffed.
fn diff_texts(head: &str, buffer: &str, args: &[&str]) -> Result<Vec<Change>, String> {
    diff_in(&std::env::temp_dir(), head, buffer, args)
}

/// Allocate a private directory atomically: a preplaced name (including a
/// symlink) is never opened or removed. On Unix, no other user can enter it.
fn private_diff_dir(parent: &Path, stem: &str) -> Result<PathBuf, String> {
    for suffix in 0..16 {
        let path = parent.join(format!("{stem}-{suffix}"));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("could not allocate private compare directory".into())
}

/// `buffer` as git compares it with `head`. HEAD holds the blob as committed
/// (LF) while a `text eol=crlf` or `autocrlf` checkout holds CRLF, which
/// `git diff HEAD` reads back as LF; the same here, so only the changed
/// lines differ. A HEAD that has CRs of its own is compared as it is. Only
/// the comparison copy changes, never the buffer or the saved bytes.
fn comparable<'a>(head: &str, buffer: &'a str) -> std::borrow::Cow<'a, str> {
    if buffer.contains("\r\n") && !head.contains('\r') {
        buffer.replace("\r\n", "\n").into()
    } else {
        buffer.into()
    }
}

/// [`diff_texts`] with its temporary files inside a private child of `dir`.
fn diff_in(dir: &Path, head: &str, buffer: &str, args: &[&str]) -> Result<Vec<Change>, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let buffer = &*comparable(head, buffer);
    if head == buffer {
        return Ok(Vec::new());
    }
    let stem = format!(
        "gentle-compare-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let private = private_diff_dir(dir, &stem)?;
    let run = || -> Result<Vec<Change>, String> {
        fs::write(private.join("HEAD"), head).map_err(|e| e.to_string())?;
        fs::write(private.join("Local"), buffer).map_err(|e| e.to_string())?;
        let out = crate::features::backend::git(&private, &[])
            .args([
                "diff",
                "--no-index",
                "--no-color",
                "--no-ext-diff",
                "--unified=0",
            ])
            .args(args)
            .args(["--", "HEAD", "Local"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        diff_changes::no_index_changes(out.status.code(), &String::from_utf8_lossy(&out.stdout))
    };
    let result = run();
    let _ = fs::remove_dir_all(private);
    result
}

/// An editor over `text` with the file editor's own look and syntax.
fn editor(
    text: String,
    language: Option<&'static str>,
    readonly: bool,
    (whitespace, guides): (bool, bool),
    (line_numbers, wrap): (bool, bool),
    window: &mut Window,
    cx: &mut Context<FileView>,
) -> Entity<EditorState> {
    let editor = cx.new(|cx| {
        let state = EditorState::new(window, cx)
            .line_number(line_numbers)
            .soft_wrap(wrap);
        match language {
            Some(lang) => state.language(lang),
            None => state,
        }
        .default_value(text)
    });
    editor.update(cx, |state, cx| {
        state.set_show_whitespaces(whitespace, window, cx);
        state.set_indent_guides(guides, window, cx);
        if readonly {
            state.set_readonly(true, cx);
        }
    });
    editor
}

/// Whether HEAD's blob (`git cat-file -s`'s output, `None` when git gave
/// none: no such blob) is small enough to read.
fn head_gate(len: Option<String>) -> Result<(), Notice> {
    match len.and_then(|len| len.trim().parse::<u64>().ok()) {
        Some(len) => fits(len, preview::FILE, true),
        None => Ok(()),
    }
}

/// What Edit here opens with, HEAD's text, the file's text and its size, or
/// the notice for why it can't.
fn edit_inputs(
    head: Result<Option<String>, Notice>,
    local: Result<(String, u64), Notice>,
) -> Result<(String, String, u64), Notice> {
    let head = head?.unwrap_or_default();
    let (text, size) = local?;
    Ok((head, text, size))
}

/// A notice as one line: its title, then what it says when that is plain text.
fn notice_line(notice: &Notice, cx: &App) -> String {
    let title = language::text(cx, notice.title);
    match &notice.detail {
        Detail::Text(text) => format!("{title}: {text}"),
        Detail::Key(key) => format!("{title}: {}", language::text(cx, key)),
        Detail::TooLarge { .. } => title,
    }
}

impl Compare {
    /// Make the bands of both editors show `changes`.
    pub(super) fn paint(&self, changes: &[Change], highlight: Highlight, cx: &mut App) {
        let fills = |text: &str, side: Side| {
            if highlight == Highlight::None {
                return Vec::new();
            }
            diff_changes::bands(text, changes, side)
                .into_iter()
                .map(|(kind, range)| {
                    RangeDecoration::new(range)
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(band_color(kind))
                })
                .collect::<Vec<_>>()
        };
        self.head_bands
            .set(fills(&self.head_text, Side::Original), cx);
        let local = self.local.read(cx).text().to_string();
        self.local_bands.set(fills(&local, Side::Local), cx);
    }
}

impl FileView {
    /// Give both compare editors the whitespace and indent-guide choices.
    pub(super) fn apply_editor_looks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Compare(compare) = &self.body else {
            return;
        };
        let (whitespace, guides) = (self.whitespace, self.indent_guides);
        for editor in [&compare.head, &compare.local] {
            editor.update(cx, |state, cx| {
                state.set_show_whitespaces(whitespace, window, cx);
                state.set_indent_guides(guides, window, cx);
            });
        }
    }

    /// Set line numbers and wrapping on the two active compare editors.
    pub(super) fn apply_compare_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Compare(compare) = &self.body else {
            return;
        };
        let (line_numbers, wrap) = (self.line_numbers, self.diff_wraps());
        for editor in [&compare.head, &compare.local] {
            editor.update(cx, |state, cx| {
                state.set_line_number(line_numbers, window, cx);
                state.set_soft_wrap(wrap, window, cx);
            });
        }
    }

    /// Whether the header offers "Edit here": over a workspace diff of a file
    /// that exists locally (not a History commit's, not a deleted file's, not
    /// a notice), in a pane whose host lets edits live in a diff.
    pub(super) fn offers_edit_here(&self) -> bool {
        self.edit_here
            && !self.separate
            && !self
                .patch
                .as_ref()
                .is_some_and(|source| source.root.is_remote())
            && matches!(self.body, Body::Diff(_) | Body::Compare(_))
            && !self.meta.link
            && self.edit_blocked().is_none()
    }

    pub(super) fn toggle_edit_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.body {
            Body::Diff(_) => self.enter_edit_here(window, cx),
            Body::Compare(_) => self.leave_edit_here(window, cx),
            _ => {}
        }
    }

    /// Read HEAD's text and the file off the UI thread, then swap the diff
    /// for the two editors.
    fn enter_edit_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source), true) = (self.patch.clone(), self.offers_edit_here()) else {
            return;
        };
        let path = self.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let spec = format!("HEAD:./{}", source.rel);
                    // Untracked files and unborn branches have no HEAD text.
                    // Its size is asked first: never collect a blob past the
                    // limit.
                    let head = read(&source.root, &["cat-file", "-s", &spec])
                        .and_then(head_gate)
                        .and_then(|()| read(&source.root, &["show", &spec]));
                    (edit_inputs(head, read_text(&path, true)), stamp_of(&path))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (inputs, stamp) = loaded;
                if !matches!(this.body, Body::Diff(_)) {
                    return;
                }
                match inputs {
                    Ok((head, text, size)) => {
                        this.show_compare(head, text, size, stamp, window, cx)
                    }
                    // The read-only diff stays; say why the editor didn't open.
                    Err(notice) => {
                        let why = notice_line(&notice, cx);
                        window.push_notification(Notification::warning(why), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn show_compare(
        &mut self,
        head: String,
        text: String,
        size: u64,
        stamp: Option<super::Stamp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plain = !preview::colors(size);
        self.meta.size = Some(size);
        self.meta.plain = plain;
        let token = content_language(&self.path).0.filter(|_| !plain);
        let looks = (self.whitespace, self.indent_guides);
        let appearance = (self.line_numbers, self.diff_wraps());
        let head_editor = editor(head.clone(), token, true, looks, appearance, window, cx);
        let local = editor(text, token, false, looks, appearance, window, cx);
        let (head_bands, local_bands) = (
            head_editor.update(cx, |state, cx| {
                state.create_range_decorations_collection(Vec::new(), cx)
            }),
            local.update(cx, |state, cx| {
                state.create_range_decorations_collection(Vec::new(), cx)
            }),
        );
        let scroll = |editor: &Entity<EditorState>, pane: Pane, cx: &mut Context<Self>| {
            cx.observe(editor, move |this, _, cx| this.mirror_scroll_from(pane, cx))
        };
        let line = self
            .changes
            .get(self.current.unwrap_or(0))
            .map(Change::edit_line);
        self.edit = Some(Editing {
            session: next_session(),
            saved: local.read(cx).text().clone(),
            dirty: stamp.is_none(),
            stamp,
            saving: false,
            just_saved: false,
            banner: None,
            _changes: cx.subscribe(&local, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_dirty(cx);
                    this.schedule_recompute(RECOMPUTE_DEBOUNCE, cx);
                }
            }),
            _poll: Self::watch(self.path.clone(), true, window, cx),
            _flash: Task::ready(()),
        });
        self.body = Body::Compare(Box::new(Compare {
            _scroll: [
                scroll(&head_editor, Pane::Left, cx),
                scroll(&local, Pane::Right, cx),
            ],
            head: head_editor,
            local: local.clone(),
            head_text: head.into(),
            head_bands,
            local_bands,
            mirror: ScrollMirror::default(),
            recompute: Task::ready(()),
            leave_on_save: false,
            leave_when_settled: false,
        }));
        if let Some(line) = line {
            local.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(line.saturating_sub(1), 0), window, cx)
            });
        }
        self.refresh_dirty(cx);
        // The file may have moved on since the patch was read.
        self.schedule_recompute(Duration::ZERO, cx);
    }

    /// One editor reports its scroll: put the other where it is.
    fn mirror_scroll_from(&mut self, from: Pane, cx: &mut Context<Self>) {
        let Body::Compare(compare) = &mut self.body else {
            return;
        };
        let (this, other) = match from {
            Pane::Left => (&compare.head, &compare.local),
            Pane::Right => (&compare.local, &compare.head),
        };
        let y = f32::from(this.read(cx).scroll_offset().y);
        if let Some(to) = compare.mirror.follow(from, y) {
            other.update(cx, |state, cx| {
                let x = state.scroll_offset().x;
                state.set_scroll_offset(point(x, px(to)), cx);
            });
        }
    }

    /// Compute the changes again once typing has paused for `delay`.
    pub(super) fn schedule_recompute(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let ignore = self.ignore.args();
        let Body::Compare(compare) = &mut self.body else {
            return;
        };
        let (head, local) = (compare.head_text.clone(), compare.local.clone());
        compare.recompute = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok(buffer) = this.update(cx, |_, cx| local.read(cx).text().to_string()) else {
                return;
            };
            let lines = buffer.lines().count() as u32;
            let found = cx
                .background_executor()
                .spawn(async move { diff_texts(&head, &buffer, ignore) })
                .await;
            let _ = this.update(cx, |this, cx| this.apply_recompute(found, lines, cx));
        });
    }

    /// Show freshly computed changes; a failed run keeps the last ones.
    fn apply_recompute(
        &mut self,
        found: Result<Vec<Change>, String>,
        lines: u32,
        cx: &mut Context<Self>,
    ) {
        let (Body::Compare(compare), Ok(changes)) = (&self.body, found) else {
            return;
        };
        compare.paint(&changes, self.highlight, cx);
        self.current = self.current.filter(|at| *at < changes.len());
        self.changes = changes;
        self.patch_lines = lines;
        cx.notify();
    }

    /// ↑ / ↓ in the compare view: the Local cursor goes to the change.
    pub(super) fn show_change_in_compare(
        &self,
        change: &Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Body::Compare(compare) = &self.body {
            let row = change.edit_line().saturating_sub(1);
            compare.local.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(row, 0), window, cx)
            });
        }
    }

    /// Leave the compare view, asking first about unsaved edits.
    fn leave_edit_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_unsaved() {
            self.leave_edit_here_now(window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        let title = language::text(cx, "files.viewer.leave_title");
        let why = language::text(cx, "files.viewer.leave_why");
        let (save, discard, cancel) = (
            language::text(cx, "files.viewer.save"),
            language::text(cx, "files.viewer.leave_discard"),
            language::text(cx, "files.viewer.leave_cancel"),
        );
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (saves, discards) = (this.clone(), this.clone());
            let discard_button = ActionButton::new("file-view-discard-edits")
                .small()
                .danger()
                .label(discard.clone())
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let _ = discards.update(cx, |this, cx| this.leave_edit_here_now(window, cx));
                });
            alert
                .title(title.clone())
                .description(why.clone())
                .child(div().pt_2().child(discard_button))
                .ok_text(save.clone())
                .cancel_text(cancel.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = saves.update(cx, |this, cx| this.save_and_leave(window, cx));
                    true
                })
        });
    }

    /// The leave dialog's Save: write the buffer, and go back to the diff
    /// when it lands (see [`Self::saved_in_compare`]).
    fn save_and_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Compare(compare) = &mut self.body {
            compare.leave_on_save = true;
        }
        self.save(&Save, window, cx);
        if !self.has_unsaved() && !self.edit.as_ref().is_some_and(|edit| edit.saving) {
            self.saved_in_compare(true, window, cx);
        }
    }

    /// A save ended (`ok`): when it was the leave dialog's, go back to the
    /// diff on success and stay on the buffer (with the failure banner) on
    /// failure.
    pub(super) fn saved_in_compare(
        &mut self,
        ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Body::Compare(compare) = &mut self.body else {
            return;
        };
        if std::mem::take(&mut compare.leave_when_settled) {
            if ok {
                self.leave_edit_here_now(window, cx);
            }
            return;
        }
        if !std::mem::take(&mut compare.leave_on_save) || !ok {
            return;
        }
        // A prior save may have been in flight when Save was chosen, or the
        // user may have typed more while this write ran. Never drop that
        // newer buffer: save its current snapshot before leaving.
        if self.has_unsaved() {
            self.save(&Save, window, cx);
            let saving = self.edit.as_ref().is_some_and(|edit| edit.saving);
            if let Body::Compare(compare) = &mut self.body {
                compare.leave_on_save = saving;
            }
        } else {
            self.leave_edit_here_now(window, cx);
        }
    }

    /// Back to the read-only diff, loaded again from what is on disk now.
    fn leave_edit_here_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saving = self.edit.as_ref().is_some_and(|edit| edit.saving);
        let Body::Compare(compare) = &mut self.body else {
            return;
        };
        // The write still holds the buffer's snapshot: leave once it lands.
        if saving {
            compare.leave_when_settled = true;
            return;
        }
        self.edit = None;
        self.meta.lines = None;
        self.load_diff(false, window, cx);
        cx.notify();
    }

    /// The two editors, and the stripe beside them.
    pub(super) fn render_compare(&self, compare: &Compare, cx: &mut Context<Self>) -> AnyElement {
        let code = |editor: &Entity<EditorState>| {
            Editor::new(editor)
                .appearance(false)
                .font_family(ui::mono())
                .text_size(ui::code_rems(12.5))
                .size_full()
        };
        let content = h_flex()
            .size_full()
            .gap_2()
            .child(
                // HEAD is read-only: a tinted surface sets it apart.
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .rounded_lg()
                    .bg(ui::surface())
                    .overflow_hidden()
                    .child(code(&compare.head)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(code(&compare.local)),
            );
        self.stripe_beside(content.into_any_element(), cx)
    }

    /// The "Edit here" toggle, selected while editing.
    pub(super) fn edit_here_button(&self, cx: &mut Context<Self>) -> ActionButton {
        let on = matches!(self.body, Body::Compare(_));
        ActionButton::new("file-view-edit-here")
            .ghost()
            .xsmall()
            .icon(gpui_kit::component::Icon::new(
                gpui_kit::assets::IconName::Columns2,
            ))
            .tooltip(language::text(
                cx,
                if on {
                    "files.viewer.edit_here_off"
                } else {
                    "files.viewer.edit_here"
                },
            ))
            .selected(on)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_edit_here(window, cx)))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the glob would bring GPUI's `test` attribute along.
    use super::{Change, Kind, diff_in, diff_texts};
    use std::fs;

    #[test]
    fn a_changed_buffer_is_diffed_against_head_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("gentle-compare-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let found = diff_in(&dir, "a\nb\nc\n", "a\nB\nc\nd\n", &[]).unwrap();
        let left_over = fs::read_dir(&dir).unwrap().count();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            found,
            vec![
                Change {
                    original_start: 2,
                    original_len: 1,
                    local_start: 2,
                    local_len: 1
                },
                // An addition names the original line it sits before.
                Change {
                    original_start: 4,
                    original_len: 0,
                    local_start: 4,
                    local_len: 1
                },
            ]
        );
        assert_eq!(left_over, 0);
    }

    #[cfg(unix)]
    #[test]
    fn private_diff_directory_skips_symlinks_and_excludes_other_users() {
        use super::private_diff_dir;
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let parent = std::env::temp_dir().join(format!(
            "compare-private-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        let victim = parent.join("victim");
        fs::write(&victim, "untouched").unwrap();
        let occupied = parent.join("collision-0");
        symlink(&victim, &occupied).unwrap();
        fs::create_dir(parent.join("collision-1")).unwrap();
        let allocated = private_diff_dir(&parent, "collision").unwrap();
        assert_eq!(allocated, parent.join("collision-2"));
        assert_eq!(fs::metadata(&allocated).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "untouched");
        fs::remove_dir_all(&parent).unwrap();
    }

    #[gpui::test]
    fn leaving_after_an_in_flight_save_preserves_newer_edits(cx: &mut gpui_kit::TestAppContext) {
        use super::{Body, FileView, Save};
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-save-race") else {
            return;
        };
        let path = dir.join("edit.txt");
        let (root, file) = (dir.path().to_path_buf(), path.clone());
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, file, window, cx));
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        let local = view.read_with(window, |view, _| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected an editable compare");
            };
            compare.local.clone()
        });
        window.update(|window, cx| {
            local.update(cx, |editor, cx| editor.set_value("first\n", window, cx));
            view.update(cx, |view, cx| {
                view.refresh_dirty(cx);
                view.save(&Save, window, cx);
            });
            // The first write has not run yet. The leave dialog's Save must
            // also persist this newer text before dropping the compare.
            local.update(cx, |editor, cx| editor.set_value("second\n", window, cx));
            view.update(cx, |view, cx| {
                view.refresh_dirty(cx);
                view.save_and_leave(window, cx);
            });
        });
        window.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
        view.read_with(window, |view, _| {
            assert!(!view.has_unsaved());
            assert!(matches!(view.body, Body::Diff(_)));
        });
    }

    #[gpui::test]
    fn highlighting_none_clears_compare_bands_and_keeps_them_clear_after_recompute(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{Body, Duration, FileView, diff_texts};
        use crate::features::files::viewer::Highlight;
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-highlight-none") else {
            return;
        };
        let (root, path) = (dir.path().to_path_buf(), dir.join("edit.txt"));
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, path, window, cx));
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        view.read_with(window, |view, cx| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected compare")
            };
            assert!(!compare.local_bands.get_ranges(cx).is_empty());
        });
        window.update(|_, cx| {
            view.update(cx, |view, cx| view.set_highlight(Highlight::None, cx));
        });
        view.read_with(window, |view, cx| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected compare")
            };
            assert!(compare.head_bands.get_ranges(cx).is_empty());
            assert!(compare.local_bands.get_ranges(cx).is_empty());
        });
        window.update(|window, cx| {
            view.update(cx, |view, cx| {
                let Body::Compare(compare) = &view.body else {
                    panic!("expected compare")
                };
                compare
                    .local
                    .update(cx, |state, cx| state.set_value("different\n", window, cx));
                view.schedule_recompute(Duration::ZERO, cx);
            });
        });
        window.run_until_parked();
        view.read_with(window, |view, cx| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected compare")
            };
            assert_eq!(compare.local.read(cx).text().to_string(), "different\n");
            assert_eq!(
                view.changes,
                diff_texts(&compare.head_text, "different\n", &[]).unwrap()
            );
            assert!(compare.head_bands.get_ranges(cx).is_empty());
            assert!(compare.local_bands.get_ranges(cx).is_empty());
        });
    }

    #[gpui::test]
    fn the_stripe_follows_the_recomputed_changes_in_edit_here(cx: &mut gpui_kit::TestAppContext) {
        use super::{Body, Duration, FileView, diff_texts};
        use crate::features::files::overview;
        use crate::features::git;
        use gentle_core::diff_changes::marks;
        use gpui_kit::component::input::InputEvent;

        let Some(dir) = git::tests::stat_dirty_repo("compare-stripe-live") else {
            return;
        };
        // HEAD has 40 numbered lines; the working file changes four of them.
        let head: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let edit = |text: &str| {
            let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
            for at in [2, 12, 22, 32] {
                lines[at] = format!("changed {at}");
            }
            lines.join("\n") + "\n"
        };
        let git = |args: &[&str]| {
            let ok = pi_rpc::command("git")
                .current_dir(dir.path())
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        let path = dir.join("edit.txt");
        fs::write(&path, &head).unwrap();
        git(&["add", "edit.txt"]);
        git(&["commit", "-q", "-m", "numbered"]);
        fs::write(&path, edit(&head)).unwrap();
        let root = dir.path().to_path_buf();
        let file = path.clone();
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, file, window, cx));
        window.run_until_parked();
        let read_only = view.read_with(window, |view, _| view.stripe_marks());
        assert_eq!(read_only.len(), 4);
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        // Type a fifth change, far from the others.
        let mut typed = edit(&head);
        typed = typed.replace("line 37\n", "typed 37\nextra\n");
        window.update(|window, cx| {
            view.update(cx, |view, cx| {
                let Body::Compare(compare) = &view.body else {
                    panic!("expected compare")
                };
                compare.local.update(cx, |state, cx| {
                    state.set_value(&typed, window, cx);
                    // What typing reports (`set_value` is silent).
                    cx.emit(InputEvent::Change);
                });
            });
        });
        window.executor().advance_clock(Duration::from_millis(400));
        window.run_until_parked();
        for _ in 0..50 {
            if view.read_with(window, |view, _| view.changes.len()) == 5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            window.executor().advance_clock(Duration::from_millis(400));
            window.run_until_parked();
        }
        view.read_with(window, |view, _| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected compare")
            };
            let live = diff_texts(&compare.head_text, &typed, &[]).unwrap();
            assert_eq!(live.len(), 5);
            let lines = typed.lines().count() as u32;
            assert_eq!(
                view.stripe_marks(),
                marks(&live, lines, overview::MIN_FRACTION)
            );
        });
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.leave_edit_here_now(window, cx));
        });
        window.run_until_parked();
        view.read_with(window, |view, _| {
            assert!(matches!(view.body, Body::Diff(_)));
            assert_eq!(view.stripe_marks(), read_only);
        });
    }

    #[test]
    fn a_crlf_checkout_diffs_by_line_against_an_lf_head() {
        // `*.txt text eol=crlf`: HEAD's blob has LF, the work tree CRLF, and
        // `git diff HEAD` marks only the line that changed.
        let found = diff_texts("a\nb\nc\n", "a\r\nB\r\nc\r\n", &[]).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].original_start, found[0].original_len), (2, 1));
        assert_eq!((found[0].local_start, found[0].local_len), (2, 1));
        // A missing final newline still counts as a change of that line.
        let ends = diff_texts("a\nb", "a\r\nb\r\n", &[]).unwrap();
        assert_eq!(ends.len(), 1);
        assert_eq!((ends[0].original_start, ends[0].original_len), (2, 1));
    }

    #[gpui::test]
    fn a_pending_save_protects_the_pane_even_when_the_buffer_is_back_to_disk(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{Body, FileView, Save};
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-save-pending") else {
            return;
        };
        let path = dir.join("edit.txt");
        let (root, file) = (dir.path().to_path_buf(), path.clone());
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, file, window, cx));
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        let local = view.read_with(window, |view, _| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected an editable compare");
            };
            compare.local.clone()
        });
        window.update(|window, cx| {
            local.update(cx, |editor, cx| editor.set_value("A\n", window, cx));
            view.update(cx, |view, cx| {
                view.refresh_dirty(cx);
                view.save(&Save, window, cx);
            });
            // Undo to what is on disk while the write is still in flight.
            local.update(cx, |editor, cx| editor.set_value("a\nc\nd\n", window, cx));
            view.update(cx, |view, cx| view.refresh_dirty(cx));
        });
        view.read_with(window, |view, _| {
            assert!(
                view.has_unsaved(),
                "the pane must stay protected until the write settles"
            );
        });
        window.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "A\n");
    }

    #[gpui::test]
    fn discarding_waits_for_the_pending_save(cx: &mut gpui_kit::TestAppContext) {
        use super::{Body, FileView, Save};
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-discard-pending") else {
            return;
        };
        let path = dir.join("edit.txt");
        let (root, file) = (dir.path().to_path_buf(), path.clone());
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, file, window, cx));
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        let local = view.read_with(window, |view, _| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected an editable compare");
            };
            compare.local.clone()
        });
        window.update(|window, cx| {
            local.update(cx, |editor, cx| editor.set_value("A\n", window, cx));
            view.update(cx, |view, cx| {
                view.refresh_dirty(cx);
                view.save(&Save, window, cx);
                // Discard while the write runs: Edit here must not be dropped
                // out from under it.
                view.leave_edit_here_now(window, cx);
                assert!(matches!(view.body, Body::Compare(_)));
            });
        });
        window.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "A\n");
        view.read_with(window, |view, _| {
            assert!(matches!(view.body, Body::Diff(_)));
            assert!(!view.has_unsaved());
        });
    }

    #[gpui::test]
    fn a_save_from_another_editing_session_does_not_settle_this_one(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{Body, FileView, Save};
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-stale-session") else {
            return;
        };
        let path = dir.join("edit.txt");
        let (root, file) = (dir.path().to_path_buf(), path.clone());
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, file, window, cx));
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        let local = view.read_with(window, |view, _| {
            let Body::Compare(compare) = &view.body else {
                panic!("expected an editable compare");
            };
            compare.local.clone()
        });
        window.update(|window, cx| {
            local.update(cx, |editor, cx| editor.set_value("A\n", window, cx));
            view.update(cx, |view, cx| {
                view.refresh_dirty(cx);
                view.save(&Save, window, cx);
                let (session, saved) = {
                    let edit = view.edit.as_ref().unwrap();
                    (edit.session, edit.saved.clone())
                };
                // A completion of some other session's write.
                let other = local.read(cx).text().clone();
                view.finish_save(session + 1, other, Ok(None), window, cx);
                let edit = view.edit.as_ref().unwrap();
                assert!(edit.saving);
                assert!(edit.banner.is_none());
                assert_eq!(edit.saved, saved);
            });
        });
        window.run_until_parked();
        view.read_with(window, |view, _| {
            assert!(!view.edit.as_ref().unwrap().saving);
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn edit_here_is_not_offered_over_a_symlink_diff(cx: &mut gpui_kit::TestAppContext) {
        use super::FileView;
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-symlink") else {
            return;
        };
        let git = |args: &[&str]| {
            let ok = pi_rpc::command("git")
                .current_dir(dir.path())
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink("same.txt", &link).unwrap();
        git(&["add", "link.txt"]);
        git(&["commit", "-q", "-m", "link"]);
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("edit.txt", &link).unwrap();
        let root = dir.path().to_path_buf();
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, link, window, cx));
        window.run_until_parked();
        view.read_with(window, |view, _| {
            assert!(!view.offers_edit_here());
        });
        // A regular file's diff still offers it.
        let (root, file) = (dir.path().to_path_buf(), dir.join("edit.txt"));
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, file, window, cx));
        window.run_until_parked();
        view.read_with(window, |view, _| {
            assert!(view.offers_edit_here());
        });
    }

    #[gpui::test]
    fn choosing_lines_in_edit_here_keeps_the_inline_preference(cx: &mut gpui_kit::TestAppContext) {
        use super::{FileView, Highlight};
        use crate::features::git;

        let Some(dir) = git::tests::stat_dirty_repo("compare-highlight-pref") else {
            return;
        };
        let (root, path) = (dir.path().to_path_buf(), dir.join("edit.txt"));
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, window) =
            cx.add_window_view(move |window, cx| FileView::diff(root, path, window, cx));
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_edit_here(window, cx));
        });
        window.run_until_parked();
        view.read_with(window, |view, _| {
            assert_eq!(view.highlight, Highlight::Words)
        });
        // Words and Characters draw as Lines in compare: picking Lines there
        // is no change, and the read-only diff keeps Words.
        window.update(|_, cx| {
            view.update(cx, |view, cx| view.set_highlight(Highlight::Lines, cx));
        });
        view.read_with(window, |view, _| {
            assert_eq!(view.highlight, Highlight::Words)
        });
    }

    #[test]
    fn a_head_blob_past_the_hard_limit_is_refused_before_it_is_read() {
        use super::{edit_inputs, head_gate};
        // 64 MiB is the hard limit of a file in the viewer.
        assert!(head_gate(Some("67108865\n".into())).is_err());
        assert!(head_gate(Some("67108864\n".into())).is_ok());
        assert!(head_gate(Some("9\n".into())).is_ok());
        // No blob (untracked file, unborn branch): nothing to refuse.
        assert!(head_gate(None).is_ok());
        assert!(head_gate(Some("not a size".into())).is_ok());
        // A failed read of either side is the reason Edit here didn't open;
        // an untracked file opens against an empty HEAD.
        assert_eq!(
            edit_inputs(Ok(None), Ok(("x\n".into(), 2))),
            Ok((String::new(), "x\n".into(), 2))
        );
        assert!(
            edit_inputs(
                Ok(Some("h".into())),
                Err(super::Notice::new(
                    gpui_kit::assets::IconName::CircleAlert,
                    "files.viewer.notice.unreadable",
                    super::Detail::Text("gone".into()),
                ))
            )
            .is_err()
        );
    }

    #[test]
    fn highlighting_in_edit_here_reads_words_and_characters_as_lines() {
        use crate::features::files::viewer::Highlight;
        assert_eq!(Highlight::Words.in_compare(), Highlight::Lines);
        assert_eq!(Highlight::Characters.in_compare(), Highlight::Lines);
        assert_eq!(Highlight::Lines.in_compare(), Highlight::Lines);
        assert_eq!(Highlight::None.in_compare(), Highlight::None);
    }

    #[test]
    fn identical_texts_have_no_changes_and_no_git_run() {
        assert_eq!(diff_texts("same\n", "same\n", &[]), Ok(Vec::new()));
        assert_eq!(diff_texts("", "", &[]), Ok(Vec::new()));
    }

    #[test]
    fn crlf_and_a_missing_final_newline_diff_by_line() {
        let found = diff_texts("a\r\nb\r\n", "a\r\nb\r\nc", &[]).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].local_start, found[0].local_len), (3, 1));
        let ends = diff_texts("a\nb", "a\nb\n", &[]).unwrap();
        assert_eq!(ends.len(), 1);
        assert_eq!((ends[0].original_start, ends[0].original_len), (2, 1));
    }

    #[test]
    fn a_new_file_against_an_empty_head_is_one_added_run() {
        let found = diff_texts("", "x\ny\n", &[]).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind(), Kind::Added);
        assert_eq!((found[0].local_start, found[0].local_len), (1, 2));
    }

    #[test]
    fn ignore_options_leave_whitespace_only_changes_out() {
        assert_eq!(diff_texts("a b\n", "a  b\n", &["-w"]), Ok(Vec::new()));
        assert_eq!(diff_texts("a b\n", "a  b\n", &[]).unwrap().len(), 1);
    }
}
