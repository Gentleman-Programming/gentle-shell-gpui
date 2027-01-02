//! The Notes dialog of a project node: a movable modal over the window with
//! the note's text, its images as thumbnails (select one to copy, cut or
//! delete it from the keyboard; right-click for a menu; a click zooms, a
//! double-click asks the owner to open it), ways to add an image (a file
//! prompt, the clipboard) and `Cancel` / `Save`. The dialog writes nothing
//! itself: `Save` hands the text, the images and the attached files to its
//! owner ([`NotesDialogEvent::Save`]), and `Cancel` (also Escape) keeps nothing.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Escape, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gentle_core::attachments::human_size;

use crate::features::session::attachments;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The dialog's key context: Escape cancels from its title bar and buttons
/// (the text area's own Escape binding covers it while it has focus).
const KEY_CONTEXT: &str = "ProjectsNotes";
/// The context of the body while a thumbnail is selected and the text area
/// has not the keyboard: the image's copy, paste and delete keys.
const IMAGE_CONTEXT: &str = "ProjectsNotesImage";
/// The panel's width, px at 100 %.
const WIDTH: f32 = 560.;
/// The room left around the panel on every side, px at 100 %: the panel
/// never reaches the window's edge.
const MARGIN: f32 = 24.;
/// A thumbnail's side, px at 100 %.
const THUMBNAIL: f32 = 72.;
/// The text area's height, px at 100 %: its share of the panel while the
/// dialog keeps its opening size.
const TEXT_HEIGHT: f32 = 168.;
/// What a zoomed image takes before the dialog grows, px at 100 %.
const PREVIEW: f32 = 240.;
/// The most the thumbnails take before they scroll, px at 100 %.
const THUMBNAILS_MAX: f32 = 124.;

/// The opacity of the soft white (the foreground, less than full): the note
/// text and the Not started status circle share it so they cannot drift.
pub const SOFT_WHITE: f32 = 0.85;
/// The smallest the dialog can be resized to, px at 100 %.
const MIN_WIDTH: f32 = 360.;
const MIN_HEIGHT: f32 = 260.;
/// The resize corners' hit area, px.
const HANDLE: f32 = 16.;
/// The resize edges' hit area, px.
const EDGE: f32 = 6.;

/// The dialog's shortcuts, bound once by the app next to the pane's
/// ([`crate::features::projects::bind_keys`]).
pub fn bind_keys(cx: &mut App) {
    let image_keys = Some(IMAGE_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Escape, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Escape, image_keys),
        KeyBinding::new("cmd-c", CopyImage, image_keys),
        KeyBinding::new("ctrl-c", CopyImage, image_keys),
        KeyBinding::new("cmd-v", PasteImage, image_keys),
        KeyBinding::new("ctrl-v", PasteImage, image_keys),
        KeyBinding::new("delete", DeleteImage, image_keys),
        KeyBinding::new("backspace", DeleteImage, image_keys),
    ]);
}

actions!(projects_notes, [CopyImage, PasteImage, DeleteImage]);

/// What the dialog tells its owner.
#[derive(Debug, Clone, PartialEq)]
pub enum NotesDialogEvent {
    /// Save: the text as typed, the images still shown, in order, and the
    /// files attached (`name`, bytes), in order.
    Save {
        text: String,
        images: Vec<Vec<u8>>,
        files: Vec<(String, Vec<u8>)>,
    },
    /// Cancel or Escape: nothing is kept.
    Cancel,
    /// Open this image (PNG bytes) in the app's image viewer.
    OpenImage(Vec<u8>),
    /// Open this attached file (`name`, bytes) in a file pane.
    OpenFile { name: String, bytes: Vec<u8> },
}

/// A project node's note.
pub struct NotesDialog {
    title: String,
    /// The text before the first draw, until the text area exists.
    initial_text: String,
    images: Vec<Arc<Image>>,
    /// The files attached, each as (`name`, bytes).
    files: Vec<(String, Vec<u8>)>,
    /// The selected (zoomed) thumbnail; copy, cut and delete act on it.
    selected: Option<usize>,
    /// The selected file chip; delete acts on it.
    selected_file: Option<usize>,
    /// Created on the first draw: the kit's text area needs a window.
    input: Option<Entity<TextareaState>>,
    focus: FocusHandle,
    /// Where the panel sits from the window's centre.
    offset: Point<Pixels>,
    /// Where the pointer pressed the title bar, relative to the panel.
    press: Option<Point<Pixels>>,
    /// The panel's size once resized; `None` keeps its opening size.
    size: Option<Size<Pixels>>,
    /// The resize handle pressed: where, and the panel's size as drawn then.
    /// The resize pressed: where the pointer was, the panel as drawn then
    /// and the edges it drags.
    resize_from: Option<ResizeStart>,
    /// The panel's bounds as last drawn.
    panel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The bounds of the dialog's own frame as last drawn: the room it has
    /// (the workspace's inset area between its rails, or the window).
    frame_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The room the panel has, as last drawn: the window less the margin on
    /// every side. Nothing bounds it until the first draw.
    room: Option<Size<Pixels>>,
    thumbnails_scroll: ScrollHandle,
}

impl EventEmitter<NotesDialogEvent> for NotesDialog {}

impl NotesDialog {
    /// The dialog for a note: `title` is drawn in its title bar, `text`
    /// fills the text area, each of `images` (PNG bytes) is a thumbnail and
    /// each of `files` (`name`, bytes) a file chip.
    /// It opens centred over the window, blocking what is behind it.
    pub fn new(
        title: String,
        text: String,
        images: Vec<Vec<u8>>,
        files: Vec<(String, Vec<u8>)>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title,
            initial_text: text,
            images: images.into_iter().map(Self::thumbnail).collect(),
            files,
            selected: None,
            selected_file: None,
            input: None,
            focus: cx.focus_handle(),
            offset: point(px(0.), px(0.)),
            press: None,
            size: None,
            resize_from: None,
            panel_bounds: Rc::new(Cell::new(None)),
            frame_bounds: Rc::new(Cell::new(None)),
            room: None,
            thumbnails_scroll: ScrollHandle::new(),
        }
    }

    /// The note's text as it stands: what Save would hand over.
    pub fn text(&self, cx: &App) -> String {
        let initial = &self.initial_text;
        self.input.as_ref().map_or_else(
            || initial.clone(),
            |input| input.read(cx).value().to_string(),
        )
    }

    /// The dialog's keyboard focus: the workspace gives it the keyboard
    /// when it shows the dialog, as it does the other screens.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    fn thumbnail(bytes: Vec<u8>) -> Arc<Image> {
        Arc::new(Image::from_bytes(ImageFormat::Png, bytes))
    }

    /// Ask the owner to open the attached file `index` in a file pane.
    fn open_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((name, bytes)) = self.files.get(index) else {
            return;
        };
        cx.emit(NotesDialogEvent::OpenFile {
            name: name.clone(),
            bytes: bytes.clone(),
        });
    }

    fn shown_image(&self, index: usize) -> Option<&Arc<Image>> {
        self.images.get(index)
    }

    /// Keep nothing: the owner closes the dialog.
    fn cancel(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(NotesDialogEvent::Cancel);
    }

    /// Hand the text, the images and the files shown to the owner, who
    /// closes the dialog.
    fn save(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let images = self
            .images
            .iter()
            .map(|image| image.bytes.clone())
            .collect();
        cx.emit(NotesDialogEvent::Save {
            text,
            images,
            files: self.files.clone(),
        });
    }

    /// Ask the owner to open the image at `index` in the image viewer.
    pub fn open_image(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(image) = self.shown_image(index) else {
            return;
        };
        cx.emit(NotesDialogEvent::OpenImage(image.bytes.clone()));
    }

    /// Put the selected image on the clipboard as an image. Nothing is
    /// selected: nothing is written.
    pub fn copy_selected(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(image) = self.selected.and_then(|index| self.shown_image(index)) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_image(image));
    }

    /// Copy the selected image, then drop its thumbnail.
    pub fn cut_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selected(window, cx);
        self.delete_selected(cx);
    }

    /// Drop the selected thumbnail or file chip; nothing selected, nothing
    /// is dropped.
    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.selected_file.take() {
            self.files.remove(index);
            cx.notify();
        } else if let Some(index) = self.selected.take() {
            self.images.remove(index);
            cx.notify();
        }
    }

    /// Make `index` the selected (zoomed) thumbnail, taking the keyboard
    /// back from the text area as [`Self::toggle_selected`] does.
    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(index);
        self.selected_file = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Select `index` (zoomed) when another is selected, or none; restore
    /// it when it already is. The dialog takes the keyboard back from the
    /// text area, so the image's keys reach it and not the text's.
    fn toggle_selected(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == Some(index) {
            self.selected = None;
        } else if index < self.images.len() {
            self.selected = Some(index);
            self.selected_file = None;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Ask for image files; each chosen file's bytes become a thumbnail.
    /// Cancelling the prompt adds nothing.
    fn add_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(language::text(cx, "projects.notes.image_prompt").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update_in(cx, |this, _, cx| {
                this.images.extend(read_files(&paths));
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask for files; each chosen file is attached as it is. Cancelling the
    /// prompt adds nothing.
    fn import_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(language::text(cx, "projects.notes.file_prompt").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let files = paths
                    .iter()
                    .filter_map(|path| {
                        std::fs::read(path)
                            .ok()
                            .map(|bytes| (file_name(path), bytes))
                    })
                    .collect();
                this.import_files(files, window, cx);
            });
        })
        .detach();
    }

    /// Attach each of `files` (`name`, bytes) to the note. A file whose
    /// bytes aren't UTF-8 text is skipped with a notice.
    pub fn import_files(
        &mut self,
        files: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, skipped) = text_files(files);
        for name in skipped {
            let reason = language::text(cx, "projects.notes.file_skipped").replace("{}", &name);
            window.push_notification(Notification::warning(reason), cx);
        }
        self.files.extend(text);
        cx.notify();
    }

    /// Make `index` the selected file chip, taking the keyboard back from
    /// the text area as [`Self::toggle_selected`] does.
    fn select_file(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_file = Some(index);
        self.selected = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Drop the file chip `index`.
    fn remove_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_file = None;
        self.files.remove(index);
        cx.notify();
    }

    /// The clipboard's images become thumbnails; a clipboard without an
    /// image adds nothing.
    fn paste_image(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let pasted = copied_images(&item);
        if pasted.is_empty() {
            return;
        }
        self.images.extend(pasted.into_iter().map(Self::thumbnail));
        cx.notify();
    }

    /// While the title bar is dragged: keep the panel under the pointer,
    /// where it was pressed.
    fn follow_title_drag(
        &mut self,
        event: &DragMoveEvent<TitleDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(press) = self.press else {
            return;
        };
        let mut offset = event.event.position - press;
        // The panel stays inside the frame: none of its edges leaves it.
        if let Some(bounds) = self.panel_bounds.get() {
            let frame = self.frame(window);
            let moved = bounds.origin + (offset - self.offset) - frame.origin;
            let kept = kept_inside(moved, bounds.size, frame.size);
            offset += kept - moved;
        }
        self.offset = offset;
        cx.notify();
    }

    /// The frame the panel is drawn in, as last drawn: the area the
    /// workspace gives the overlay (between its rails), else the window. The
    /// window may have shrunk since (the frame is known once drawn): the last
    /// frame is kept to the window as it is now.
    fn frame(&self, window: &Window) -> Bounds<Pixels> {
        let window = Bounds {
            origin: point(px(0.), px(0.)),
            size: window.viewport_size(),
        };
        self.frame_bounds
            .get()
            .map_or(window, |frame| frame.intersect(&window))
    }

    /// The room the panel has, within its frame.
    fn room(&self, window: &Window) -> Size<Pixels> {
        self.frame(window).size
    }

    /// Make the dialog `size` big, never under the minimum; the window
    /// bounds it above.
    pub fn resize(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) {
        self.size = Some(Size {
            width: size.width.max(px(MIN_WIDTH)),
            height: size.height.max(px(MIN_HEIGHT)),
        });
        cx.notify();
    }

    /// The resize handle pressed: note the panel's bounds as drawn, where
    /// the pointer is and which `edges` it drags.
    fn start_resize(&mut self, edges: u8, window: &mut Window) {
        self.resize_from = self.panel_bounds.get().map(|bounds| ResizeStart {
            press: window.mouse_position(),
            bounds,
            edges,
            offset: self.offset,
        });
    }

    /// While a handle is dragged: the pressed edges follow the pointer (the
    /// opposite ones stay put), never under the minimum and never past the
    /// window's margin; the rest of the panel reflows to the new size.
    fn follow_resize(
        &mut self,
        event: &DragMoveEvent<ResizeDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(start) = self.resize_from else {
            return;
        };
        let frame = self.frame(window);
        let bounds = resized(&start, event.event.position - start.press, frame);
        // The panel is laid out centred, then shifted by `offset`: to land
        // on `bounds`, the shift moves by how far the top-left corner went
        // plus half the growth (the centre moves by half of it).
        self.offset = start.offset
            + (bounds.origin - start.bounds.origin)
            + point(
                (bounds.size.width - start.bounds.size.width) / 2.,
                (bounds.size.height - start.bounds.size.height) / 2.,
            );
        self.resize(bounds.size, cx);
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        ui::screen_header().child(
            div()
                .id("projects-notes-title")
                .debug_selector(|| "projects-notes-title".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .cursor(CursorStyle::OpenHand)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, _| {
                        this.press = Some(window.mouse_position() - this.offset);
                    }),
                )
                .on_drag(TitleDrag, |_, _, _, cx| cx.new(|_| DragGhost))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(13.5 / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(self.title.clone()),
                ),
        )
    }

    fn render_text(&self) -> impl IntoElement {
        div()
            .debug_selector(|| "projects-notes-text".into())
            .w_full()
            // It takes the text's share of the panel's height, and grows
            // with the dialog.
            .flex_1()
            .flex_basis(rems(TEXT_HEIGHT / 16.))
            .min_h_0()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(ui::well())
            .border_1()
            .border_color(ui::border_strong())
            .text_size(rems(13. / 16.))
            .child(
                Textarea::new(self.input.as_ref().expect("built on the first draw"))
                    .appearance(false)
                    // What is typed reads as a soft white, not the brightest text.
                    .text_color(ui::fg().opacity(SOFT_WHITE))
                    .size_full(),
            )
    }

    /// The thumbnails, wrapping; one selected is zoomed in its place.
    fn render_thumbnails(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let row = div()
            .id("projects-notes-images")
            .debug_selector(|| "projects-notes-images".into())
            .w_full()
            .min_h_0()
            .flex()
            .gap_2()
            .when(self.selected.is_none(), |d| {
                // It yields first when the window is short: its thumbnails
                // wrap, and what doesn't fit is cut.
                d.flex_initial()
                    .min_h_0()
                    .overflow_hidden()
                    .flex_wrap()
                    .when(self.images.len() > 3, |d| {
                        d.max_h(rems(THUMBNAILS_MAX / 16.))
                            .overflow_y_scroll()
                            .vertical_scrollbar(&self.thumbnails_scroll)
                    })
            })
            // A zoomed image shares the panel's height with the text, as
            // large as fits the row, keeping its shape.
            .when(self.selected.is_some(), |d| {
                d.flex_1().flex_basis(rems(PREVIEW / 16.))
            });
        let mut thumbnails = Vec::with_capacity(self.images.len());
        for (index, image) in self.images.iter().enumerate() {
            thumbnails.push(self.render_thumbnail(index, image.clone(), cx));
        }
        let row = row.children(thumbnails);
        // Off a thumbnail, the menu offers only Paste.
        row.test_support()
            .context_menu(move |menu, _, cx| image_menu(view.clone(), menu, None, cx))
            .into_any_element()
    }

    fn render_thumbnail(
        &self,
        index: usize,
        image: Arc<Image>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity().downgrade();
        let zoomed = self.selected == Some(index);
        div()
            .id(SharedString::from(format!("projects-notes-image-{index}")))
            .debug_selector(move || format!("projects-notes-image-{index}"))
            .relative()
            // Zoomed: the image is as large as fits the row (its shape
            // kept inside), the small ones keep their place around it.
            .when(zoomed, |d| d.flex_1().min_h_0())
            .when(!zoomed, |d| d.flex_none().size(rems(THUMBNAIL / 16.)))
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(if zoomed {
                ui::accent()
            } else {
                ui::border_strong()
            })
            .bg(ui::well())
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.select(index, window, cx)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    let count = match event {
                        ClickEvent::Mouse(mouse) => mouse.down.click_count,
                        _ => 1,
                    };
                    match count {
                        // The first click of a double-click selects; the
                        // second opens, and never toggles again.
                        2 => this.open_image(index, cx),
                        _ => this.toggle_selected(index, window, cx),
                    }
                }
            }))
            .test_support()
            .context_menu(move |menu, _, cx| image_menu(view.clone(), menu, Some(index), cx))
            .child(img(image).size_full().object_fit(if zoomed {
                ObjectFit::Contain
            } else {
                ObjectFit::Cover
            }))
            .child(self.render_remove(index, cx))
            .into_any_element()
    }

    /// The thumbnail's small remove button; it stays in the corner when zoomed.
    fn render_remove(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        ActionButton::new(SharedString::from(format!("projects-notes-remove-{index}")))
            .debug_selector(move || format!("projects-notes-remove-{index}"))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .tooltip(language::text(cx, "projects.notes.remove_image"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = None;
                this.images.remove(index);
                cx.notify();
            }))
            .absolute()
            .top_0()
            .right_0()
    }

    /// The attached files, wrapping: a chip each, with its name and size;
    /// one selected. Nothing is drawn without files.
    fn render_files(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.files.is_empty() {
            return None;
        }
        let row = div()
            .id("projects-notes-files")
            .debug_selector(|| "projects-notes-files".into())
            .w_full()
            .flex_none()
            .min_h_0()
            .flex()
            .flex_wrap()
            .gap_2();
        let mut chips = Vec::with_capacity(self.files.len());
        for (index, (name, bytes)) in self.files.iter().enumerate() {
            chips.push(self.render_file(index, name, bytes.len(), cx));
        }
        Some(row.children(chips).into_any_element())
    }

    /// One file's chip: a click on its name selects it and asks the owner
    /// to open the file, its × drops it, and right-click offers Delete only.
    fn render_file(
        &self,
        index: usize,
        name: &str,
        bytes: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity().downgrade();
        let selected = self.selected_file == Some(index);
        let chip = SharedString::from(format!("projects-notes-file-chip-{index}"));
        h_flex()
            .id(chip)
            .debug_selector(move || format!("projects-notes-file-chip-{index}"))
            .flex_none()
            .max_w_full()
            .gap_1()
            .pl_2()
            .pr_1()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(if selected {
                ui::accent()
            } else {
                ui::border_strong()
            })
            .bg(ui::well())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.select_file(index, window, cx)),
            )
            .test_support()
            .context_menu(move |menu, _, cx| file_menu(view.clone(), index, menu, cx))
            .child(
                div()
                    .id(SharedString::from(format!("projects-notes-file-{index}")))
                    .debug_selector(move || format!("projects-notes-file-{index}"))
                    .min_w_0()
                    .truncate()
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_file(index, window, cx);
                        this.open_file(index, cx);
                    }))
                    .text_size(rems(12. / 16.))
                    .text_color(ui::fg())
                    .child(file_label(name, bytes)),
            )
            .child(
                ActionButton::new(SharedString::from(format!(
                    "projects-notes-remove-file-{index}"
                )))
                .debug_selector(move || format!("projects-notes-remove-file-{index}"))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .tooltip(language::text(cx, "projects.notes.remove_file"))
                .on_click(cx.listener(move |this, _, _, cx| this.remove_file(index, cx))),
            )
            .into_any_element()
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .flex_none()
            // A narrow panel stacks the two buttons.
            .flex_wrap()
            .gap_2()
            .child(
                ActionButton::new("projects-notes-add-image")
                    .debug_selector(|| "projects-notes-add-image".into())
                    .small()
                    .icon(Icon::new(IconName::Image))
                    .label(language::text(cx, "projects.notes.add_image"))
                    .on_click(cx.listener(|this, _, window, cx| this.add_image(window, cx))),
            )
            .child(
                ActionButton::new("projects-notes-import-file")
                    .debug_selector(|| "projects-notes-import-file".into())
                    .small()
                    .icon(Icon::new(IconName::FileText))
                    .label(language::text(cx, "projects.notes.import_file"))
                    .on_click(cx.listener(|this, _, window, cx| this.import_file(window, cx))),
            )
            .child(
                ActionButton::new("projects-notes-paste-image")
                    .debug_selector(|| "projects-notes-paste-image".into())
                    .small()
                    .icon(Icon::new(IconName::ClipboardPaste))
                    .label(language::text(cx, "projects.notes.paste_image"))
                    .on_click(cx.listener(|this, _, _, cx| this.paste_image(cx))),
            )
    }

    /// The eight resize handles over the panel's sides and corners, one
    /// mechanism: each is a strip along the `edges` it drags, with that
    /// edge's cursor; the corners are [`HANDLE`] px, the sides [`EDGE`] px
    /// (between the corners). The bottom-right corner carries a diagonal
    /// of dots, the grip that says the panel resizes.
    fn render_handles(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .children(RESIZE_HANDLES.iter().map(|(name, edges, cursor)| {
                let corners = px(HANDLE);
                div()
                    .id(SharedString::from(format!("projects-notes-resize-{name}")))
                    .debug_selector(move || format!("projects-notes-resize-{name}"))
                    .absolute()
                    .when(edges & EDGE_TOP != 0, |d| d.top_0())
                    .when(edges & EDGE_BOTTOM != 0, |d| d.bottom_0())
                    .when(edges & EDGE_LEFT != 0, |d| d.left_0())
                    .when(edges & EDGE_RIGHT != 0, |d| d.right_0())
                    // Across: the edge's strip (a corner: both strips).
                    .when(edges & (EDGE_TOP | EDGE_BOTTOM) != 0, |d| d.h(px(EDGE)))
                    .when(edges & (EDGE_LEFT | EDGE_RIGHT) != 0, |d| d.w(px(EDGE)))
                    .when(
                        edges & (EDGE_TOP | EDGE_BOTTOM) != 0
                            && edges & (EDGE_LEFT | EDGE_RIGHT) == 0,
                        // Along: between the two corners.
                        |d| d.left(corners).right(corners),
                    )
                    .when(
                        edges & (EDGE_LEFT | EDGE_RIGHT) != 0
                            && edges & (EDGE_TOP | EDGE_BOTTOM) == 0,
                        |d| d.top(corners).bottom(corners),
                    )
                    // A corner: a square, not two thin strips.
                    .when(
                        edges & (EDGE_TOP | EDGE_BOTTOM) != 0
                            && edges & (EDGE_LEFT | EDGE_RIGHT) != 0,
                        |d| d.size(corners),
                    )
                    .cursor(*cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, _| this.start_resize(*edges, window)),
                    )
                    .on_drag(ResizeDrag, |_, _, _, cx| cx.new(|_| DragGhost))
                    // The grip's dots, from the corner inwards.
                    .when(*edges == EDGE_RIGHT | EDGE_BOTTOM, |d| {
                        d.children((0..3).map(|step| {
                            let inset = px(4. + 4. * step as f32);
                            div()
                                .absolute()
                                .right(inset)
                                .bottom(inset)
                                .size(px(2.))
                                .rounded_full()
                                .bg(ui::muted())
                        }))
                    })
            }))
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .flex_none()
            .justify_end()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(ui::border())
            .child(ui::tab_stop(
                ActionButton::new("projects-notes-cancel")
                    .debug_selector(|| "projects-notes-cancel".into())
                    .small()
                    .label(language::text(cx, "projects.notes.cancel"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(NotesDialogEvent::Cancel))),
            ))
            .child(ui::tab_stop(
                ActionButton::new("projects-notes-save")
                    .debug_selector(|| "projects-notes-save".into())
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Check))
                    .label(language::text(cx, "projects.notes.save"))
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            ))
    }
}

impl Render for NotesDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The kit's text area is built with a window, so it exists from the
        // first draw on; it takes the keyboard then.
        if self.input.is_none() {
            let text = self.initial_text.clone();
            self.input =
                Some(cx.new(|cx| TextareaState::new(window, cx).rows(6).default_value(text)));
            self.input
                .as_ref()
                .expect("the text area was just created")
                .update(cx, |state, cx| state.focus(window, cx));
        }
        // The image keys belong to the body only while a thumbnail is
        // selected and the text area would not take them for its own copy.
        let text_focused = self
            .input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
        let item_keys = (self.selected.is_some() || self.selected_file.is_some()) && !text_focused;
        let measured = self.panel_bounds.clone();
        let framed = self.frame_bounds.clone();
        // The frame bounds the panel: it opens no wider than the room left
        // around it, and a size asked for is kept within that room.
        let viewport = self.room(window);
        let room = size(
            px(f32::max(0., f32::from(viewport.width) - 2. * MARGIN)),
            px(f32::max(0., f32::from(viewport.height) - 2. * MARGIN)),
        );
        self.room = Some(room);
        // The panel is laid out centred over the window, then shifted by
        // `offset`. The window may have shrunk since the panel was last
        // drawn, so its place is bounded again on every draw, as a drag
        // bounds it, against the size it will have: last drawn's, kept to
        // a size asked for and to the room.
        let fitted = |wanted: Pixels, room: Pixels| px(f32::min(wanted.into(), room.into()));
        let width = WIDTH.min(f32::from(room.width));
        if let Some(drawn) = self.panel_bounds.get() {
            let panel = size(
                fitted(
                    self.size.map_or(drawn.size.width, |size| size.width),
                    room.width,
                ),
                fitted(
                    self.size.map_or(drawn.size.height, |size| size.height),
                    room.height,
                ),
            );
            let centred = point(
                (viewport.width - panel.width) / 2.,
                (viewport.height - panel.height) / 2.,
            );
            self.offset = kept_inside(centred + self.offset, panel, viewport) - centred;
        }
        // The workspace paints the scrim of its modals once, under them.
        let (backdrop, panel) = ui::workspace_screen(Some(width));
        let panel = panel
            .relative()
            // Never wider than what holds it.
            .max_w_full()
            // Nor taller than the room the window leaves it.
            .max_h(room.height)
            .when_some(self.size, |d, size| {
                d.w(fitted(size.width, room.width))
                    .h(fitted(size.height, room.height))
            })
            // The panel's bounds as drawn, for the resize handle.
            .child(
                canvas(
                    move |bounds, _, _| measured.set(Some(bounds)),
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0(),
            )
            .child(self.render_title_bar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .p_5()
                    .child(self.render_text())
                    .child(self.render_actions(cx))
                    .child(self.render_thumbnails(cx))
                    .children(self.render_files(cx)),
            )
            .child(self.render_footer(cx))
            .child(self.render_handles(cx))
            .track_focus(&self.focus)
            .key_context(if item_keys {
                IMAGE_CONTEXT
            } else {
                KEY_CONTEXT
            })
            .on_action(cx.listener(Self::cancel))
            .on_action(
                cx.listener(|this, _: &CopyImage, window, cx| this.copy_selected(window, cx)),
            )
            .on_action(cx.listener(|this, _: &PasteImage, _, cx| this.paste_image(cx)))
            .on_action(cx.listener(|this, _: &DeleteImage, _, cx| this.delete_selected(cx)));
        backdrop
            .occlude()
            .debug_selector(|| "projects-notes".into())
            // The dialog's frame as drawn, for the room the panel has.
            .child(
                canvas(
                    move |bounds, _, _| framed.set(Some(bounds)),
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0(),
            )
            .on_drag_move(cx.listener(Self::follow_title_drag))
            .on_drag_move(cx.listener(Self::follow_resize))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.press = None;
                    this.resize_from = None;
                }),
            )
            .child(
                div()
                    .debug_selector(|| "projects-notes-panel".into())
                    .relative()
                    .left(self.offset.x)
                    .top(self.offset.y)
                    .child(ui::pop_in("projects-notes-panel", panel)),
            )
    }
}
/// The right-click menu of the thumbnail `index` (every item) or of the
/// row off the thumbnails (Paste only). Items run the dialog's own paths.
fn image_menu(
    view: WeakEntity<NotesDialog>,
    menu: PopupMenu,
    index: Option<usize>,
    cx: &App,
) -> PopupMenu {
    type Run = Box<dyn Fn(&mut NotesDialog, &mut Window, &mut Context<NotesDialog>)>;
    let item = |view: &WeakEntity<NotesDialog>, key: &'static str, icon: IconName, run: Run| {
        let view = view.clone();
        PopupMenuItem::new(language::text(cx, key))
            .icon(Icon::new(icon))
            .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| run(this, window, cx));
            })
    };
    let item = |key: &'static str, icon: IconName, run: Run| item(&view, key, icon, run);
    let Some(index) = index else {
        return menu.item(item(
            "projects.notes.menu_paste",
            IconName::ClipboardPaste,
            Box::new(paste),
        ));
    };
    menu.item(item(
        "projects.notes.menu_cut",
        IconName::Scissors,
        Box::new(cut),
    ))
    .item(item(
        "projects.notes.menu_copy",
        IconName::Copy,
        Box::new(copy),
    ))
    .item(item(
        "projects.notes.menu_paste",
        IconName::ClipboardPaste,
        Box::new(paste),
    ))
    .separator()
    .item(item(
        "projects.notes.menu_delete",
        IconName::Trash,
        Box::new(move |this, window, cx| {
            this.select(index, window, cx);
            delete(this, window, cx)
        }),
    ))
}

/// `files` split into those whose bytes are UTF-8 text (kept, in order)
/// and the names of the others.
fn text_files(files: Vec<(String, Vec<u8>)>) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let mut kept = Vec::with_capacity(files.len());
    let mut skipped = Vec::new();
    for (name, bytes) in files {
        if std::str::from_utf8(&bytes).is_ok() {
            kept.push((name, bytes));
        } else {
            skipped.push(name);
        }
    }
    (kept, skipped)
}

/// A file chip's text: its name and a human size.
fn file_label(name: &str, bytes: usize) -> String {
    format!("{name} ({})", human_size(bytes as u64))
}

/// How a file is named on its chip: its file name, or its whole path when
/// it has none.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The right-click menu of the file chip `index`: Delete only.
fn file_menu(view: WeakEntity<NotesDialog>, index: usize, menu: PopupMenu, cx: &App) -> PopupMenu {
    let view = view.clone();
    menu.item(
        PopupMenuItem::new(language::text(cx, "projects.notes.menu_delete"))
            .icon(Icon::new(IconName::Trash))
            .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| {
                    this.select_file(index, window, cx);
                    this.delete_selected(cx)
                });
            }),
    )
}

fn copy(this: &mut NotesDialog, window: &mut Window, cx: &mut Context<NotesDialog>) {
    this.copy_selected(window, cx);
}

fn cut(this: &mut NotesDialog, window: &mut Window, cx: &mut Context<NotesDialog>) {
    this.cut_selected(window, cx);
}

fn paste(this: &mut NotesDialog, _: &mut Window, cx: &mut Context<NotesDialog>) {
    this.paste_image(cx);
}

fn delete(this: &mut NotesDialog, _: &mut Window, cx: &mut Context<NotesDialog>) {
    this.delete_selected(cx);
}

/// `value` kept between `low` and `high` (never under `low` when the two
/// cross, as in a window smaller than what is drawn).
fn kept_within(value: Pixels, low: Pixels, high: Pixels) -> Pixels {
    if value < low {
        low
    } else if value > high {
        if high > low { high } else { low }
    } else {
        value
    }
}

/// The panel's top-left corner, kept inside the window with the margin
/// around it: a panel the window holds has that room on every side, one it
/// doesn't sits at the margin (the window bounds it no further).
fn kept_inside(
    origin: Point<Pixels>,
    panel: Size<Pixels>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let margin = px(MARGIN);
    point(
        kept_within(origin.x, margin, viewport.width - margin - panel.width),
        kept_within(origin.y, margin, viewport.height - margin - panel.height),
    )
}

/// The title bar's drag: nothing rides the pointer.
#[derive(Clone, Copy)]
struct TitleDrag;

/// The resize's drag: nothing rides the pointer either.
#[derive(Clone, Copy)]
struct ResizeDrag;

/// The edges a resize handle drags, as bits.
const EDGE_LEFT: u8 = 1;
const EDGE_RIGHT: u8 = 2;
const EDGE_TOP: u8 = 4;
const EDGE_BOTTOM: u8 = 8;

/// Every handle: its name, the edges it drags and the cursor for them.
/// Corners first: they sit over the ends of the sides.
const RESIZE_HANDLES: [(&str, u8, CursorStyle); 8] = [
    (
        "bottom-right",
        EDGE_RIGHT | EDGE_BOTTOM,
        CursorStyle::ResizeUpRightDownLeft,
    ),
    (
        "top-left",
        EDGE_LEFT | EDGE_TOP,
        CursorStyle::ResizeUpRightDownLeft,
    ),
    (
        "top-right",
        EDGE_RIGHT | EDGE_TOP,
        CursorStyle::ResizeUpLeftDownRight,
    ),
    (
        "bottom-left",
        EDGE_LEFT | EDGE_BOTTOM,
        CursorStyle::ResizeUpLeftDownRight,
    ),
    ("left", EDGE_LEFT, CursorStyle::ResizeLeftRight),
    ("right", EDGE_RIGHT, CursorStyle::ResizeLeftRight),
    ("top", EDGE_TOP, CursorStyle::ResizeUpDown),
    ("bottom", EDGE_BOTTOM, CursorStyle::ResizeUpDown),
];

/// A resize as pressed: where the pointer was, the panel's bounds as drawn
/// then, the edges dragged and the panel's shift from the centre then.
#[derive(Clone, Copy)]
struct ResizeStart {
    press: Point<Pixels>,
    bounds: Bounds<Pixels>,
    edges: u8,
    offset: Point<Pixels>,
}

/// The panel's bounds with the `edges` of `start` dragged by `delta`:
/// the opposite edges stay put, and none leaves the frame's margin or
/// crosses the minimum size. The limits are the frame's, wherever it sits
/// in the window.
fn resized(start: &ResizeStart, delta: Point<Pixels>, frame: Bounds<Pixels>) -> Bounds<Pixels> {
    // The far edges' limits, in window coordinates as the panel's bounds.
    let (room, viewport) = (px(MARGIN), size(frame.right(), frame.bottom()));
    let mut bounds = start.bounds;
    if start.edges & EDGE_LEFT != 0 {
        let x = kept_within(
            start.bounds.left() + delta.x,
            frame.left() + room,
            start.bounds.right() - px(MIN_WIDTH),
        );
        bounds.origin.x = x;
        bounds.size.width = start.bounds.right() - x;
    }
    if start.edges & EDGE_RIGHT != 0 {
        bounds.size.width = kept_within(
            start.bounds.right() + delta.x,
            start.bounds.left() + px(MIN_WIDTH),
            viewport.width - room,
        ) - start.bounds.left();
    }
    if start.edges & EDGE_TOP != 0 {
        let y = kept_within(
            start.bounds.top() + delta.y,
            frame.top() + room,
            start.bounds.bottom() - px(MIN_HEIGHT),
        );
        bounds.origin.y = y;
        bounds.size.height = start.bounds.bottom() - y;
    }
    if start.edges & EDGE_BOTTOM != 0 {
        bounds.size.height = kept_within(
            start.bounds.bottom() + delta.y,
            start.bounds.top() + px(MIN_HEIGHT),
            viewport.height - room,
        ) - start.bounds.top();
    }
    bounds
}

/// What the pointer carries during a drag: nothing.
struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The bytes of the files at `paths`, as PNG: an image that isn't PNG
/// already (a BMP or TIFF screenshot) is re-encoded; one that doesn't decode
/// is skipped.
fn read_files(paths: &[PathBuf]) -> Vec<Arc<Image>> {
    paths
        .iter()
        .filter_map(|path| std::fs::read(path).ok())
        .filter_map(|bytes| as_png(&bytes))
        .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
        .collect()
}

/// The clipboard item's images as PNG (see [`as_png`]).
fn copied_images(item: &ClipboardItem) -> Vec<Vec<u8>> {
    item.entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) => as_png(&image.bytes),
            _ => None,
        })
        .collect()
}

/// `bytes` as PNG: unchanged when they already are, re-encoded from any
/// other format the `image` crate decodes, `None` when they don't decode.
fn as_png(bytes: &[u8]) -> Option<Vec<u8>> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};

    // Already PNG: kept as is once it decodes; a corrupt one is skipped,
    // or it would fail the whole note's save later.
    if attachments::sniff(bytes) == Some(ImageFormat::Png) {
        return image::load_from_memory(bytes).ok().map(|_| bytes.to_vec());
    }
    let decoded = image::load_from_memory(bytes).ok()?;
    let mut png = Vec::new();
    // Fast: a full-screen capture is encoded while the click waits on it.
    let encoder =
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive);
    decoded.write_with_encoder(encoder).ok()?;
    Some(png)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{
        EDGE_BOTTOM, EDGE_LEFT, EDGE_RIGHT, EDGE_TOP, MARGIN, MIN_HEIGHT, MIN_WIDTH, NotesDialog,
        NotesDialogEvent, ResizeStart, copied_images, file_label, resized, text_files,
    };
    use gpui_kit::{
        Bounds, ClipboardEntry, ClipboardItem, Entity, Image, ImageFormat, Modifiers, MouseButton,
        Pixels, TestAppContext, VisualTestContext, point, px, size,
    };

    /// A real 4×3 PNG whose pixels are `fill`: each image differs, and it
    /// decodes, as the dialog requires of what it shows. Not square: a
    /// square one zooms as tall as its row at the opening size already.
    /// decodes, as the dialog requires of what it shows.
    fn png(fill: u8) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 3, image::Rgba([fill; 4]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("a small PNG encodes");
        bytes.into_inner()
    }

    /// A text file to attach, as an import hands it over.
    fn text_file(name: &str, body: &str) -> (String, Vec<u8>) {
        (name.to_string(), body.as_bytes().to_vec())
    }

    /// Everything the dialog draws that these tests look for.
    const DRAWN: [&str; 11] = [
        "projects-notes",
        "projects-notes-title",
        "projects-notes-text",
        "projects-notes-image-0",
        "projects-notes-image-1",
        "projects-notes-remove-0",
        "projects-notes-add-image",
        "projects-notes-import-file",
        "projects-notes-paste-image",
        "projects-notes-cancel",
        "projects-notes-save",
    ];

    /// Open the dialog in a window and collect what it emits.
    fn open<'a>(
        text: &str,
        images: Vec<Vec<u8>>,
        files: Vec<(String, Vec<u8>)>,
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<NotesDialog>,
        Rc<RefCell<Vec<NotesDialogEvent>>>,
        &'a mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::bind_keys(cx);
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            NotesDialog::new("Notes".to_string(), text.to_string(), images, files, cx)
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|window, cx| {
            view.update(cx, |_, cx| {
                cx.subscribe_in(&view, window, move |_, _, event, _, _| {
                    sink.borrow_mut().push(event.clone())
                })
                .detach();
            })
        });
        (view, events, cx)
    }

    fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Option<Bounds<Pixels>> {
        cx.run_until_parked();
        cx.debug_bounds(selector)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let Some(bounds) = bounds(cx, selector) else {
            panic!("nothing is drawn as {selector}");
        };
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    /// The images on the clipboard, as bytes.
    fn clipboard_images(cx: &mut VisualTestContext) -> Vec<Vec<u8>> {
        cx.update(|_, cx| {
            cx.read_from_clipboard()
                .map(|item| copied_images(&item))
                .unwrap_or_default()
        })
    }

    #[gpui::test]
    fn the_dialog_draws_its_title_text_thumbnails_and_footer_buttons(cx: &mut TestAppContext) {
        let (view, events, cx) = open("Ship it", vec![png(1), png(2)], vec![], cx);
        for selector in DRAWN {
            let drawn = bounds(cx, selector);
            assert!(drawn.is_some(), "{selector} is drawn");
        }
        assert_eq!(view.read_with(cx, |dialog, cx| dialog.text(cx)), "Ship it");
        assert!(events.borrow().is_empty(), "nothing is emitted by drawing");
    }

    #[gpui::test]
    fn save_emits_the_text_and_the_images_it_was_given(cx: &mut TestAppContext) {
        let (_view, events, cx) = open("First line", vec![png(3), png(4)], vec![], cx);
        click(cx, "projects-notes-save");
        assert_eq!(
            *events.borrow(),
            vec![NotesDialogEvent::Save {
                text: "First line".to_string(),
                images: vec![png(3), png(4)],
                files: vec![],
            }]
        );
    }

    #[gpui::test]
    fn an_imported_file_is_drawn_as_a_chip_with_its_name_and_size_and_save_emits_it(
        cx: &mut TestAppContext,
    ) {
        let steps = text_file("steps.md", "one\ntwo\n");
        let (view, events, cx) = open("", vec![], vec![steps.clone()], cx);
        assert!(
            bounds(cx, "projects-notes-file-0").is_some(),
            "the chip is drawn"
        );
        assert!(bounds(cx, "projects-notes-remove-file-0").is_some());
        let label = view.read_with(cx, |dialog, _| {
            let (name, bytes) = &dialog.files[0];
            file_label(name, bytes.len())
        });
        assert_eq!(label, "steps.md (8 B)");

        click(cx, "projects-notes-save");
        assert_eq!(
            *events.borrow(),
            vec![NotesDialogEvent::Save {
                text: String::new(),
                images: vec![],
                files: vec![steps],
            }]
        );
    }

    #[gpui::test]
    fn removing_a_file_drops_it_from_what_save_emits(cx: &mut TestAppContext) {
        let (_view, events, cx) = open(
            "",
            vec![],
            vec![text_file("a.txt", "a"), text_file("b.txt", "bb")],
            cx,
        );
        click(cx, "projects-notes-remove-file-0");
        assert!(bounds(cx, "projects-notes-file-1").is_none());
        click(cx, "projects-notes-save");
        assert_eq!(
            *events.borrow(),
            vec![NotesDialogEvent::Save {
                text: String::new(),
                images: vec![],
                files: vec![text_file("b.txt", "bb")],
            }]
        );
    }

    #[test]
    fn a_file_that_is_not_text_is_skipped_and_the_kept_ones_stay_in_order() {
        let (kept, skipped) = text_files(vec![
            text_file("a.txt", "a"),
            ("blob.bin".to_string(), vec![0xff, 0xfe]),
            text_file("empty.md", ""),
            ("wide.bin".to_string(), vec![0xc3, 0x28]),
        ]);
        assert_eq!(
            kept,
            vec![text_file("a.txt", "a"), text_file("empty.md", "")]
        );
        assert_eq!(skipped, ["blob.bin", "wide.bin"]);
    }

    #[gpui::test]
    fn the_delete_key_drops_the_selected_file_and_leaves_the_rest(cx: &mut TestAppContext) {
        let (view, _events, cx) = open("keep", vec![png(1)], vec![text_file("ok.md", "fine")], cx);
        click(cx, "projects-notes-file-0");
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        assert!(bounds(cx, "projects-notes-file-0").is_none());
        // The image and the text stay.
        assert!(bounds(cx, "projects-notes-image-0").is_some());
        assert_eq!(view.read_with(cx, |dialog, cx| dialog.text(cx)), "keep");
    }
    /// A zoomed image is as large as fits its row, never beyond it, and no
    /// larger than the panel; a second click restores the thumbnail.
    #[gpui::test]
    fn a_zoomed_image_fits_its_preview_area_and_a_second_click_restores_it(
        cx: &mut TestAppContext,
    ) {
        let (_view, events, cx) = open("", vec![png(9), png(10), png(11)], vec![], cx);
        let small = bounds(cx, "projects-notes-image-0").unwrap().size;
        click(cx, "projects-notes-image-0");
        let area = bounds(cx, "projects-notes-images").unwrap();
        let panel = bounds(cx, "projects-notes-panel").unwrap();
        let zoomed = bounds(cx, "projects-notes-image-0").unwrap();
        assert!(
            zoomed.size.width > small.width && zoomed.size.height > small.height,
            "zoomed {zoomed:?} is larger than the thumbnail {small:?}"
        );
        assert!(
            zoomed.left() >= area.left()
                && zoomed.right() <= area.right()
                && zoomed.top() >= area.top()
                && zoomed.bottom() <= area.bottom(),
            "the zoomed image {zoomed:?} fits the preview area {area:?}: nothing to scroll"
        );
        assert!(
            zoomed.right() <= panel.right() && zoomed.bottom() <= panel.bottom(),
            "the zoomed image {zoomed:?} fits the panel {panel:?}"
        );
        // The small ones keep their place around it.
        assert_eq!(bounds(cx, "projects-notes-image-1").unwrap().size, small);
        click(cx, "projects-notes-image-0");
        assert_eq!(bounds(cx, "projects-notes-image-0").unwrap().size, small);
        assert!(events.borrow().is_empty(), "zooming opens nothing");
    }

    #[gpui::test]
    fn cancel_emits_cancel_and_no_save(cx: &mut TestAppContext) {
        let (_view, events, cx) = open("Keep nothing", vec![png(5)], vec![], cx);
        click(cx, "projects-notes-cancel");
        assert_eq!(*events.borrow(), vec![NotesDialogEvent::Cancel]);
    }

    #[gpui::test]
    fn removing_a_thumbnail_drops_that_image_from_what_save_emits(cx: &mut TestAppContext) {
        let (_view, events, cx) = open("", vec![png(6), png(7), png(8)], vec![], cx);
        click(cx, "projects-notes-remove-1");
        assert!(bounds(cx, "projects-notes-image-2").is_none());
        click(cx, "projects-notes-save");
        assert_eq!(
            *events.borrow(),
            vec![NotesDialogEvent::Save {
                text: String::new(),
                images: vec![png(6), png(8)],
                files: vec![],
            }]
        );
    }

    #[gpui::test]
    fn a_clicked_thumbnail_is_zoomed_and_a_second_click_restores_it(cx: &mut TestAppContext) {
        let (_view, events, cx) = open("", vec![png(9)], vec![], cx);
        let small = bounds(cx, "projects-notes-image-0").unwrap().size.width;
        click(cx, "projects-notes-image-0");
        let zoomed = bounds(cx, "projects-notes-image-0").unwrap().size.width;
        assert!(zoomed > small, "{zoomed} is not larger than {small}");
        click(cx, "projects-notes-image-0");
        assert_eq!(
            bounds(cx, "projects-notes-image-0").unwrap().size.width,
            small
        );
        assert!(events.borrow().is_empty(), "a single click opens nothing");
    }

    #[gpui::test]
    fn double_clicking_a_thumbnail_opens_that_image(cx: &mut TestAppContext) {
        let (view, events, cx) = open("", vec![png(10), png(11)], vec![], cx);
        click(cx, "projects-notes-image-0");
        cx.update(|_, cx| view.update(cx, |dialog, cx| dialog.open_image(1, cx)));
        assert_eq!(*events.borrow(), vec![NotesDialogEvent::OpenImage(png(11))]);
    }

    #[gpui::test]
    fn the_copy_key_puts_the_selected_image_on_the_clipboard(cx: &mut TestAppContext) {
        let (view, events, cx) = open("text to keep", vec![png(12), png(13)], vec![], cx);
        click(cx, "projects-notes-image-1");
        cx.update(|window, cx| view.update(cx, |dialog, cx| dialog.copy_selected(window, cx)));
        assert_eq!(clipboard_images(cx), vec![png(13)]);
        // The copy key too, as the keyboard gives it.
        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-c");
        #[cfg(not(target_os = "macos"))]
        cx.simulate_keystrokes("ctrl-c");
        cx.run_until_parked();
        assert_eq!(clipboard_images(cx), vec![png(13)]);
        assert_eq!(
            view.read_with(cx, |dialog, cx| dialog.text(cx)),
            "text to keep",
            "copying an image leaves the text alone"
        );
        assert!(events.borrow().is_empty());
    }

    #[gpui::test]
    fn delete_removes_the_selected_thumbnail_and_cut_copies_it_first(cx: &mut TestAppContext) {
        let (view, events, cx) = open("", vec![png(14), png(15)], vec![], cx);
        click(cx, "projects-notes-image-0");
        cx.update(|window, cx| view.update(cx, |dialog, cx| dialog.cut_selected(window, cx)));
        assert_eq!(clipboard_images(cx), vec![png(14)]);
        click(cx, "projects-notes-image-0");
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        assert!(bounds(cx, "projects-notes-image-0").is_none());
        click(cx, "projects-notes-save");
        assert_eq!(
            *events.borrow(),
            vec![NotesDialogEvent::Save {
                text: String::new(),
                images: vec![],
                files: vec![],
            }]
        );
    }

    #[gpui::test]
    fn enter_in_the_text_area_inserts_a_newline_and_escape_cancels(cx: &mut TestAppContext) {
        let (view, events, cx) = open("one", vec![], vec![], cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |dialog, cx| dialog.text(cx))
                .chars()
                .filter(|c| *c == '\n')
                .count(),
            1,
            "Enter belongs to the text area: a newline, not a save"
        );
        assert!(events.borrow().is_empty());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(*events.borrow(), vec![NotesDialogEvent::Cancel]);
    }

    #[gpui::test]
    fn dragging_the_title_bar_moves_the_dialog(cx: &mut TestAppContext) {
        let (_view, _events, cx) = open("", vec![], vec![], cx);
        let before = bounds(cx, "projects-notes-title").expect("the title bar is drawn");
        let press = before.center();
        let moved = press + point(px(40.), px(24.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        // The first move starts the drag; the second carries it.
        cx.simulate_mouse_move(
            press + point(px(6.), px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let after = bounds(cx, "projects-notes-title").expect("the title bar is drawn");
        assert_eq!(after.origin.x - before.origin.x, px(40.));
        assert_eq!(after.origin.y - before.origin.y, px(24.));
    }

    /// The resize handle `selector` dragged by the mouse by `by`.
    fn drag_handle(cx: &mut VisualTestContext, selector: &'static str, by: (f32, f32)) {
        let handle = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        let press = handle.center();
        let moved = press + point(px(by.0), px(by.1));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        // The first move starts the drag; the second carries it.
        let sign = |v: f32| if v < 0. { -4. } else { 4. };
        cx.simulate_mouse_move(
            press + point(px(sign(by.0)), px(sign(by.1))),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
    }

    /// Within four pixels: each drag starts from the panel's drawn bounds,
    /// whose border the scaled window rounds (a pixel or two per drag).
    fn near(a: Pixels, b: Pixels) -> bool {
        (a - b).abs() <= px(4.)
    }

    #[gpui::test]
    fn every_side_and_corner_resizes_the_dialog_from_the_mouse(cx: &mut TestAppContext) {
        let (_view, _events, cx) = open("text", vec![png(1)], vec![], cx);
        let first = bounds(cx, "projects-notes-panel").unwrap();
        for (name, _) in [
            ("top-left", ()),
            ("top", ()),
            ("top-right", ()),
            ("left", ()),
            ("right", ()),
            ("bottom-left", ()),
            ("bottom", ()),
            ("bottom-right", ()),
        ] {
            let selector: &'static str =
                Box::leak(format!("projects-notes-resize-{name}").into_boxed_str());
            let handle = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is drawn"));
            assert!(
                handle.size.width >= px(6.) && handle.size.height >= px(6.),
                "{selector} {handle:?} catches the mouse"
            );
            // Each drag grows the panel by 20 px on that side; what the
            // opposite side does is looked at below per side.
            drag_handle(
                cx,
                selector,
                match name {
                    "top-left" => (-20., -20.),
                    "top" => (0., -20.),
                    "top-right" => (20., -20.),
                    "left" => (-20., 0.),
                    _ => (20., 20.),
                },
            );
        }
        let last = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            last.size.width > first.size.width && last.size.height > first.size.height,
            "eight drags grew {first:?} to {last:?}"
        );
    }

    /// The edges dragged, and what each does to the panel's bounds.
    #[gpui::test]
    fn resizing_from_the_left_the_top_and_the_top_right_moves_their_sides(cx: &mut TestAppContext) {
        let (view, _events, cx) = open("text", vec![png(1)], vec![], cx);
        let first = bounds(cx, "projects-notes-panel").unwrap();

        // The left edge dragged out: the left side moves, the right stays.
        drag_handle(cx, "projects-notes-resize-left", (-30., 0.));
        let left = bounds(cx, "projects-notes-panel").unwrap();
        assert!(near(left.left(), first.left() - px(30.)), "{left:?}");
        assert!(near(left.right(), first.right()), "{left:?}");
        assert!(near(left.top(), first.top()), "{left:?}");
        assert!(
            view.read_with(cx, |dialog, _| dialog.size.map(|s| s.width))
                .is_some_and(|width| near(width, first.size.width + px(30.))),
            "the public handler got the left edge's growth"
        );

        // The top edge dragged out: the top side moves, the bottom stays.
        drag_handle(cx, "projects-notes-resize-top", (0., -20.));
        let top = bounds(cx, "projects-notes-panel").unwrap();
        assert!(near(top.top(), left.top() - px(20.)), "{top:?}");
        assert!(near(top.bottom(), left.bottom()), "{top:?}");
        assert!(near(top.left(), left.left()), "{top:?}");

        // The top-right corner dragged in: its two sides move, the others stay.
        drag_handle(cx, "projects-notes-resize-top-right", (-10., 15.));
        let corner = bounds(cx, "projects-notes-panel").unwrap();
        assert!(near(corner.right(), top.right() - px(10.)), "{corner:?}");
        assert!(near(corner.top(), top.top() + px(15.)), "{corner:?}");
        assert!(near(corner.left(), top.left()), "{corner:?}");
        assert!(
            near(corner.bottom(), top.bottom()),
            "bottom {corner:?} {top:?}"
        );
        assert!(
            near(corner.top(), left.top() - px(5.)),
            "up 20 then down 15: {corner:?} from {left:?}"
        );

        // The content reflows with it: the text area is taller than at first.
        let text = bounds(cx, "projects-notes-text").unwrap();
        assert!(text.size.height > px(0.));
        // Up 20, down 15: five taller than at first.
        assert!(
            near(corner.size.height, left.size.height + px(5.)),
            "{corner:?} from {left:?}"
        );
    }

    #[gpui::test]
    fn resizing_makes_the_text_area_take_the_new_size(cx: &mut TestAppContext) {
        let (_view, _events, cx) = open("text", vec![png(1)], vec![], cx);
        let text_before = bounds(cx, "projects-notes-text").unwrap();
        drag_handle(cx, "projects-notes-resize-bottom-right", (80., 60.));
        let panel = bounds(cx, "projects-notes-panel").unwrap();
        let text_after = bounds(cx, "projects-notes-text").unwrap();
        assert!(
            text_after.size.width > text_before.size.width,
            "the text area widens with the panel: {text_after:?}"
        );
        assert!(
            text_after.size.height > text_before.size.height,
            "the text area grows with the panel: {text_after:?}"
        );
        assert!(
            text_after.right() <= panel.right() && text_after.bottom() <= panel.bottom(),
            "the text area stays inside {panel:?}"
        );
        // The actions and the footer keep their height.
        for selector in ["projects-notes-save", "projects-notes-add-image"] {
            assert!(bounds(cx, selector).is_some(), "{selector} stays drawn");
        }
    }

    #[gpui::test]
    fn a_resize_never_goes_under_the_minimum_or_past_the_window(cx: &mut TestAppContext) {
        let (_view, _events, cx) = open("text", vec![], vec![], cx);
        let first = bounds(cx, "projects-notes-panel").unwrap();
        // Every handle dragged far inwards: never under the minimum.
        drag_handle(cx, "projects-notes-resize-bottom-right", (-2000., -2000.));
        let smallest = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            smallest.size.width >= px(MIN_WIDTH) && smallest.size.height >= px(MIN_HEIGHT),
            "{smallest:?}"
        );
        assert!(
            smallest.size.width < first.size.width && smallest.size.height < first.size.height,
            "{smallest:?} shrank from {first:?}"
        );
        // Every handle dragged far outwards: never past the window's margin.
        let window = bounds(cx, "projects-notes").unwrap();
        drag_handle(cx, "projects-notes-resize-top-left", (-2000., -2000.));
        let out = bounds(cx, "projects-notes-panel").unwrap();
        drag_handle(cx, "projects-notes-resize-bottom-right", (2000., 2000.));
        let full = bounds(cx, "projects-notes-panel").unwrap();
        for panel in [out, full] {
            assert!(
                panel.left() >= px(0.)
                    && panel.top() >= px(0.)
                    && panel.right() <= window.right()
                    && panel.bottom() <= window.bottom(),
                "{panel:?} stays inside {window:?}"
            );
        }
        assert!(
            full.size.width > smallest.size.width && full.size.height > smallest.size.height,
            "it grew back: {full:?}"
        );
    }

    #[gpui::test]
    fn resizing_grows_the_dialog_its_text_area_and_the_zoomed_image(cx: &mut TestAppContext) {
        let (view, _events, cx) = open("", vec![png(16)], vec![], cx);
        let text_before = bounds(cx, "projects-notes-text").unwrap().size.height;
        click(cx, "projects-notes-image-0");
        let image_before = bounds(cx, "projects-notes-image-0").unwrap().size.height;
        // Four fifths of the window, which the dialog then fills exactly.
        let window = bounds(cx, "projects-notes").unwrap().size;
        let wanted = size(window.width * 0.8, window.height * 0.8);
        cx.update(|_, cx| view.update(cx, |dialog, cx| dialog.resize(wanted, cx)));
        let panel = bounds(cx, "projects-notes-panel").unwrap().size;
        assert_eq!(panel.width, wanted.width);
        assert_eq!(panel.height, wanted.height);
        let text_after = bounds(cx, "projects-notes-text").unwrap().size.height;
        let image_after = bounds(cx, "projects-notes-image-0").unwrap().size.height;
        assert!(
            text_after > text_before,
            "the text area grows: {text_after}"
        );
        assert!(
            image_after > image_before,
            "the zoomed image grows: {image_after}"
        );
    }

    /// The window `width` px wide, `view` redrawn as the platform would.
    fn narrow(view: &Entity<NotesDialog>, cx: &mut VisualTestContext, width: f32) {
        cx.simulate_resize(size(px(width), px(400.)));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_narrow_window_shrinks_the_dialog_inside_it(cx: &mut TestAppContext) {
        let (view, _events, cx) = open("text", vec![png(1), png(2), png(3)], vec![], cx);
        narrow(&view, cx, 320.);
        let window = bounds(cx, "projects-notes").unwrap();
        let panel = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            panel.size.width <= px(272.),
            "no wider than the window less its margins: {}",
            panel.size.width
        );
        assert!(
            panel.left() >= px(0.) && panel.right() <= window.right(),
            "the panel {panel:?} fits across the window {window:?}"
        );
        assert!(
            panel.top() >= px(0.) && panel.bottom() <= window.bottom(),
            "the panel {panel:?} fits down the window {window:?}"
        );
        // The text area and the image row take the panel's width, not more.
        for selector in ["projects-notes-text", "projects-notes-images"] {
            let inner = bounds(cx, selector).unwrap();
            assert!(
                inner.left() >= panel.left() && inner.right() <= panel.right(),
                "{selector} {inner:?} stays inside the panel {panel:?}"
            );
        }
        // Thumbnails wrap once they don't fit.
        let first = bounds(cx, "projects-notes-image-0").unwrap();
        let third = bounds(cx, "projects-notes-image-2").unwrap();
        assert!(
            third.origin.y > first.origin.y,
            "the third thumbnail {third:?} wraps below the first {first:?}"
        );
        // Asked for more than the window: kept within its room.
        cx.update(|_, cx| {
            view.update(cx, |dialog, cx| dialog.resize(size(px(900.), px(900.)), cx))
        });
        let panel = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            panel.right() <= window.right() && panel.bottom() <= window.bottom(),
            "{panel:?}"
        );
        assert!(panel.left() >= px(0.) && panel.top() >= px(0.), "{panel:?}");
    }

    #[gpui::test]
    fn a_shrunken_window_keeps_the_moved_dialog_and_its_footer_inside_it(cx: &mut TestAppContext) {
        let (view, _events, cx) = open("text", vec![], vec![], cx);
        // Dragged to the window's bottom-right corner, where it fits then.
        let press = bounds(cx, "projects-notes-title").unwrap().center();
        let moved = press + point(px(2000.), px(2000.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            press + point(px(6.), px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let before = bounds(cx, "projects-notes-panel").unwrap();
        let wide = bounds(cx, "projects-notes").unwrap();
        assert!(
            before.right() > wide.right() - px(600.),
            "the drag brought it near the right edge: {before:?} in {wide:?}"
        );
        // The window shrinks on both sides: the panel and its footer stay inside.
        narrow(&view, cx, 320.);
        let window = bounds(cx, "projects-notes").unwrap();
        let panel = bounds(cx, "projects-notes-panel").unwrap();
        let save = bounds(cx, "projects-notes-save").unwrap();
        assert!(
            panel.left() >= px(0.)
                && panel.right() <= window.right()
                && panel.top() >= px(0.)
                && panel.bottom() <= window.bottom(),
            "the panel {panel:?} stays inside the shrunken window {window:?}"
        );
        assert!(
            save.right() <= window.right() && save.bottom() <= window.bottom(),
            "the footer {save:?} stays inside the shrunken window {window:?}"
        );
    }

    /// The left and top limits are the frame's own margin, not the
    /// window's: the frame offset from the origin, dragging the left and
    /// top handles far out leaves them at the frame's margin and keeps the
    /// right and bottom edges where they were.
    #[test]
    fn resizing_out_keeps_the_frame_margin_on_every_side() {
        let frame = Bounds {
            origin: point(px(48.), px(40.)),
            size: size(px(800.), px(600.)),
        };
        let start = ResizeStart {
            press: point(px(0.), px(0.)),
            bounds: Bounds {
                origin: point(px(400.), px(100.)),
                size: size(px(560.), px(300.)),
            },
            edges: EDGE_LEFT | EDGE_TOP,
            offset: point(px(0.), px(0.)),
        };
        let out = resized(&start, point(px(-500.), px(-500.)), frame);
        assert_eq!(out.left(), frame.left() + px(MARGIN), "{out:?}");
        assert_eq!(out.top(), frame.top() + px(MARGIN), "{out:?}");
        assert_eq!(
            (out.right(), out.bottom()),
            (start.bounds.right(), start.bounds.bottom()),
            "{out:?}"
        );
        let start = ResizeStart {
            edges: EDGE_RIGHT | EDGE_BOTTOM,
            ..start
        };
        let out = resized(&start, point(px(500.), px(500.)), frame);
        assert_eq!(out.right(), frame.right() - px(MARGIN), "{out:?}");
        assert_eq!(out.bottom(), frame.bottom() - px(MARGIN), "{out:?}");
        assert_eq!(
            (out.left(), out.top()),
            (start.bounds.left(), start.bounds.top()),
            "{out:?}"
        );
    }

    /// A window shrunk under the dialog gets it redrawn at once: the panel
    /// and its Save and Cancel stay inside, with nothing else changed.
    #[gpui::test]
    fn a_shrunken_window_keeps_the_dialog_and_its_footer_inside_unasked(cx: &mut TestAppContext) {
        let (_view, _events, cx) = open("text", vec![png(1)], vec![], cx);
        let before = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            before.size.height > px(240.),
            "taller than the window to come: {before:?}"
        );
        cx.simulate_resize(size(px(1024.), px(260.)));
        cx.run_until_parked();
        let window = bounds(cx, "projects-notes").unwrap();
        let panel = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            panel.top() >= px(0.) && panel.bottom() <= window.bottom(),
            "the panel {panel:?} stays inside the shrunken window {window:?}"
        );
        for selector in ["projects-notes-save", "projects-notes-cancel"] {
            let button = bounds(cx, selector).unwrap();
            assert!(
                button.bottom() <= window.bottom(),
                "{selector} {button:?} stays inside the shrunken window {window:?}"
            );
        }
    }
    #[gpui::test]
    fn a_corrupt_png_is_skipped_and_a_valid_one_in_the_same_paste_is_added(
        cx: &mut TestAppContext,
    ) {
        let (_view, _events, cx) = open("", vec![], vec![], cx);
        let mut corrupt = b"\x89PNG\r\n\x1a\n".to_vec();
        corrupt.extend([0xde, 0xad, 0xbe, 0xef, 0x00, 0x11, 0x22, 0x33]);
        // Two images on the clipboard: the corrupt one first.
        let valid = Image::from_bytes(ImageFormat::Png, png(21));
        let broken = Image::from_bytes(ImageFormat::Png, corrupt);
        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(broken), ClipboardEntry::Image(valid)],
            })
        });
        cx.run_until_parked();
        click(cx, "projects-notes-paste-image");
        assert!(
            bounds(cx, "projects-notes-image-1").is_none(),
            "the corrupt PNG adds no thumbnail"
        );
        assert!(
            bounds(cx, "projects-notes-image-0").is_some(),
            "the valid PNG in the same paste is added"
        );
    }

    #[gpui::test]
    fn dragging_past_the_edge_keeps_the_dialog_inside_the_window(cx: &mut TestAppContext) {
        let (view, _events, cx) = open("", vec![], vec![], cx);
        narrow(&view, cx, 320.);
        let window = bounds(cx, "projects-notes").unwrap();
        let before = bounds(cx, "projects-notes-panel").unwrap();
        // Dragged far past the window's bottom-right corner.
        let press = bounds(cx, "projects-notes-title").unwrap().center();
        let moved = press + point(px(600.), px(600.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            press + point(px(6.), px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let after = bounds(cx, "projects-notes-panel").unwrap();
        assert!(
            after.origin.x > before.origin.x,
            "the drag moved it: {after:?}"
        );
        assert!(
            after.left() >= px(0.)
                && after.top() >= px(0.)
                && after.right() <= window.right()
                && after.bottom() <= window.bottom(),
            "the panel {after:?} stays inside the window {window:?}"
        );
    }
}
