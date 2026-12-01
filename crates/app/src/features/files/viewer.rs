//! A file pane: an editable, syntax-highlighted source buffer that saves with
//! ⌘S and follows outside writes, or a file's read-only working-tree diff
//! against HEAD. Markdown files also render: in place of the buffer, or
//! beside it, live as you type.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use gentle_core::header_layout::{HeaderBudget, needs_action_row};
use gentle_core::image_viewer::{self, ImageKind, ImageZoom};
use gentle_core::preview::{self, Fit, Limits};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{
    Diff, DiffFile, DiffFileStatus, DiffHoverHighlight, DiffMode, DiffState,
};
use gpui_kit::component::input::{Editor, EditorState, InputEvent, Rope, RopeExt as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::{FrontmatterPlugin, MarkdownExtensions, TextView, TextViewState};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{file_icon, human_size, language, mermaid};
use crate::shared::pane::{CloseViewer, ShowInPane};
use crate::shared::ui;

actions!(file_view, [Save]);

/// Key context of a file pane, where ⌘S saves.
const CONTEXT: &str = "GentleFileView";
/// How often an open file is checked for outside writes while it has focus.
const POLL: Duration = Duration::from_millis(800);
/// The same for an unfocused pane, which may be in a hidden tab or
/// workspace: nobody sees it change.
const POLL_UNFOCUSED: Duration = Duration::from_secs(5);
/// How long the header says "Saved".
const SAVED_FLASH: Duration = Duration::from_millis(1600);
/// How long typing pauses before the Markdown preview catches up.
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(150);
/// The header's language chip for content too large for syntax colors.
const PLAIN_NOTE: &str = "Plain text";

enum Body {
    Loading,
    Code(Entity<EditorState>),
    Diff(Entity<DiffState>),
    Image(ImageState),
    Notice {
        icon: IconName,
        title: SharedString,
        detail: SharedString,
        /// Over a soft size limit: offers to load it anyway.
        load_anyway: bool,
    },
}

#[derive(Clone)]
struct ImageState {
    kind: ImageKind,
    image: Arc<Image>,
    dims: Option<(u32, u32)>,
    zoom: ImageZoom,
    viewport: Rc<Cell<(f32, f32)>>,
    scroll: ScrollHandle,
    space_pan: bool,
    pan_anchor: Option<(Point<Pixels>, Point<Pixels>)>,
}

struct PreparedImage {
    kind: ImageKind,
    format: ImageFormat,
    bytes: Vec<u8>,
    dims: Option<(u32, u32)>,
    size: u64,
}

impl PreparedImage {
    fn from_bytes(kind: ImageKind, bytes: Vec<u8>) -> Result<Self, Notice> {
        let size = bytes.len() as u64;
        let mut dims = image_viewer::dimensions(kind, &bytes);
        if dims.is_none()
            && !kind.is_svg()
            && let Ok(sz) = imagesize::blob_size(&bytes)
        {
            let w = u32::try_from(sz.width).map_err(|_| {
                Notice::new(
                    IconName::CircleAlert,
                    "Image too large to preview",
                    format!("{} × {} exceeds dimension limit", sz.width, sz.height),
                )
            })?;
            let h = u32::try_from(sz.height).map_err(|_| {
                Notice::new(
                    IconName::CircleAlert,
                    "Image too large to preview",
                    format!("{} × {} exceeds dimension limit", sz.width, sz.height),
                )
            })?;
            if w > 0 && h > 0 {
                dims = Some((w, h));
            }
        }
        if let Some(d) = dims {
            image_viewer::check_decoded_limits(d).map_err(|msg| {
                Notice::new(IconName::CircleAlert, "Image too large to preview", msg)
            })?;
        }
        let (format, rendered_bytes) = if kind == ImageKind::Ico {
            let (png, ico_dims) = decode_ico_to_png(&bytes).map_err(|msg| {
                Notice::new(IconName::CircleAlert, "Can't preview this image", msg)
            })?;
            dims = Some(ico_dims);
            (ImageFormat::Png, png)
        } else {
            (gpui_image_format(kind), bytes)
        };
        Ok(Self {
            kind,
            format,
            bytes: rendered_bytes,
            dims,
            size,
        })
    }
}

impl ImageState {
    fn from_prepared(prepared: PreparedImage) -> Self {
        let image = Arc::new(Image::from_bytes(prepared.format, prepared.bytes));
        Self {
            kind: prepared.kind,
            image,
            dims: prepared.dims,
            zoom: ImageZoom::Fit,
            viewport: Rc::default(),
            scroll: ScrollHandle::new(),
            space_pan: false,
            pan_anchor: None,
        }
    }

    fn try_from_bytes(kind: ImageKind, bytes: Vec<u8>) -> Result<Self, Notice> {
        PreparedImage::from_bytes(kind, bytes).map(Self::from_prepared)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SvgMode {
    Source,
    Preview,
}

impl SvgMode {
    const ALL: [SvgMode; 2] = [SvgMode::Source, SvgMode::Preview];
    const LABELS: [&'static str; 2] = ["Source", "Preview"];

    fn index(self) -> usize {
        match self {
            Self::Source => 0,
            Self::Preview => 1,
        }
    }
}

struct SvgPreview {
    mode: SvgMode,
    state: ImageState,
    _debounce: Task<()>,
    _focus: Subscription,
    _blur: Subscription,
}

/// Header facts, filled as the content loads.
#[derive(Default)]
struct Meta {
    size: Option<u64>,
    dimensions: Option<(u32, u32)>,
    lines: Option<usize>,
    language: &'static str,
    /// Diff mode: status label, additions, deletions.
    change: Option<(&'static str, usize, usize)>,
    /// Too large for syntax colors (see [`preview::colors`]).
    plain: bool,
}

pub struct FileView {
    path: PathBuf,
    /// Breadcrumb: muted prefix, bold leaf.
    crumbs: (String, String),
    diff: bool,
    /// Where a diff comes from, to load it again past its size limit;
    /// `None` in file mode.
    patch: Option<PatchSource>,
    /// A commit's diff shows its short hash here; `None` is the work tree's.
    commit: Option<String>,
    body: Body,
    meta: Meta,
    /// File mode with an editable buffer; `None` for diffs and notices.
    edit: Option<Editing>,
    /// A Markdown file's view mode and rendered preview; `None` otherwise.
    markdown: Option<Markdown>,
    /// An `.svg` file's view mode and rendered preview; `None` otherwise.
    svg: Option<SvgPreview>,
    focus: FocusHandle,
    /// The header's width in the last frame, for fitting its facts.
    header_width: Rc<Cell<f32>>,
    /// How a diff shows its two sides (Unified until the header's toggle or
    /// [`Self::set_diff_mode`] picks another).
    diff_mode: DiffMode,
    /// Long diff lines wrap; `None` follows the mode (Split wraps, so the
    /// new side stays in view) until the header's wrap button picks.
    diff_wrap: Option<bool>,
}

/// What a diff pane runs git for.
#[derive(Clone)]
struct PatchSource {
    root: PathBuf,
    /// The path relative to `root`, with `/` separators.
    rel: String,
    /// A commit and its first parent; `None` for the work tree.
    commit: Option<(String, Option<String>)>,
}

/// A diff pane's Split · Unified toggle, in header order.
const DIFF_MODES: [DiffMode; 2] = [DiffMode::Split, DiffMode::Unified];
const DIFF_LABELS: [&str; 2] = ["Split", "Unified"];

/// How a Markdown pane shows its buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdMode {
    Edit,
    Split,
    Preview,
}

impl MdMode {
    /// In header order.
    const ALL: [MdMode; 3] = [MdMode::Edit, MdMode::Split, MdMode::Preview];
    const LABELS: [&'static str; 3] = ["Edit", "Split", "Preview"];

    /// The mode last picked this session, which new Markdown panes open in.
    fn last() -> Self {
        Self::ALL
            .get(usize::from(LAST_MD_MODE.load(Ordering::Relaxed)))
            .copied()
            .unwrap_or(MdMode::Preview)
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }
}

/// [`MdMode::index`] of the mode last picked; files open rendered until then.
static LAST_MD_MODE: AtomicU8 = AtomicU8::new(2);

/// A Markdown file's rendered side.
struct Markdown {
    mode: MdMode,
    /// The buffer rendered by the same component as agent replies.
    preview: Entity<TextViewState>,
    /// The file's directory: relative links and images resolve against it.
    dir: Arc<Path>,
    images: Arc<EmbeddedImages>,
    /// Mermaid blocks drawn as images.
    diagrams: Arc<mermaid::Diagrams>,
    /// Mermaid blocks in the document: with no renderer installed, the
    /// preview offers to download it.
    diagram_blocks: usize,
    _renderer: Subscription,
    mdx: bool,
    /// The editor scroll top last mirrored into the split preview.
    mirrored: Option<Pixels>,
    /// The preview's scroll position and block count when its text was last
    /// replaced: a re-parse that changes the block count resets the list to
    /// the top, and this puts it back.
    restore: Rc<Cell<Option<(ListOffset, usize)>>>,
    /// The rem size the preview's blocks were measured at: the list only
    /// measures them again by itself when its width changes.
    measured_at: Rc<Cell<Option<Pixels>>>,
    _debounce: Task<()>,
    _scroll: Subscription,
    _focus: Subscription,
}

/// The editable buffer against the file on disk.
struct Editing {
    /// The text last read from or written to disk.
    saved: Rope,
    /// The buffer differs from `saved`, or the file is gone from disk.
    dirty: bool,
    /// The file's metadata when `saved` was read or written; `None` once
    /// the file is gone.
    stamp: Option<Stamp>,
    saving: bool,
    /// Briefly set after a save lands, for the header's "Saved".
    just_saved: bool,
    banner: Option<Banner>,
    _changes: Subscription,
    _poll: Task<()>,
    _flash: Task<()>,
}

/// A non-blocking notice above the buffer.
enum Banner {
    /// The file changed on disk under unsaved edits; holds the disk text.
    Conflict(String),
    /// The file is gone from disk.
    Deleted,
    /// The last save failed with this error.
    SaveFailed(SharedString),
}

impl FileView {
    /// Show `path` in an editor with syntax highlighting and line numbers.
    /// ⌘S saves it; outside writes reload a clean buffer and ask before
    /// replacing unsaved edits. Markdown opens in the mode last picked this
    /// session, rendered until one is. A file over its soft size limit
    /// shows a notice that loads it anyway, off the UI thread.
    pub fn open(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            crumbs: ui::split_path(&path),
            meta: Meta {
                language: language(&path).1,
                ..Meta::default()
            },
            path,
            diff: false,
            patch: None,
            commit: None,
            body: Body::Loading,
            edit: None,
            markdown: None,
            svg: None,
            focus: cx.focus_handle(),
            header_width: Rc::default(),
            diff_mode: DiffMode::Unified,
            diff_wrap: None,
        };
        cx.on_release(|this: &mut Self, cx| this.release_images(cx))
            .detach();
        if let Some(kind) = image_kind(&this.path).filter(|k| !k.is_svg()) {
            this.meta.language = kind.label();
            this.load_image(kind, false, window, cx);
            return this;
        }
        // Stat before reading: a write in between shows up as a change.
        let stamp = stamp_of(&this.path);
        match read_text(&this.path, false) {
            Ok((text, size)) => this.show_text(text, size, stamp, false, window, cx),
            Err(notice) => this.show_notice(notice, cx),
        }
        this
    }

    fn load_image(
        &mut self,
        kind: ImageKind,
        asked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.body = Body::Loading;
        let path = self.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_image_from_disk(&path, kind, asked) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let focused = this.focus.contains_focused(window, cx);
                match loaded {
                    Ok(prepared) => {
                        let size = prepared.size;
                        this.show_image(ImageState::from_prepared(prepared), size, cx);
                    }
                    Err(notice) => this.show_notice(notice, cx),
                }
                this.refocus(focused, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The file past its soft size limit: read off the UI thread, then shown.
    fn load_file_anyway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.body = Body::Loading;
        let path = self.path.clone();
        if let Some(kind) = image_kind(&path).filter(|k| !k.is_svg()) {
            self.load_image(kind, true, window, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let (stamp, read) = cx
                .background_executor()
                .spawn(async move { (stamp_of(&path), read_text(&path, true)) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let focused = this.focus.contains_focused(window, cx);
                match read {
                    Ok((text, size)) => this.show_text(text, size, stamp, true, window, cx),
                    Err(notice) => this.show_notice(notice, cx),
                }
                this.refocus(focused, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Content replaced the notice while the pane had focus: give it to
    /// what takes keys now (the editor or the diff).
    fn refocus(&self, focused: bool, window: &mut Window, cx: &mut Context<Self>) {
        if focused {
            let handle = self.focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    fn release_images(&mut self, cx: &mut App) {
        if let Body::Image(state) = &self.body {
            state.image.clone().remove_asset(cx);
        }
        if let Some(svg) = &self.svg {
            svg.state.image.clone().remove_asset(cx);
        }
    }

    fn show_notice(&mut self, notice: Notice, cx: &mut App) {
        self.release_images(cx);
        self.svg = None;
        self.meta.size = notice.size.or(self.meta.size);
        self.body = notice.into_body();
    }

    fn show_image(&mut self, state: ImageState, size: u64, cx: &mut App) {
        self.release_images(cx);
        self.svg = None;
        self.meta.size = Some(size);
        self.meta.dimensions = state.dims;
        self.meta.language = state.kind.label();
        self.body = Body::Image(state);
    }

    /// Put `text` (the file's `size` bytes, read at `stamp`) in the editor;
    /// `asked` when the user loaded it past its soft size limit, so outside
    /// writes are read past it too.
    fn show_text(
        &mut self,
        text: String,
        size: u64,
        stamp: Option<Stamp>,
        asked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.path.clone();
        // Too large for syntax colors: plain text, and Markdown as source.
        let plain = !preview::colors(size);
        self.meta.size = Some(size);
        self.meta.plain = plain;
        let token = language(&path).0.filter(|_| !plain);
        let diagrams = Arc::new(mermaid::Diagrams::default());
        let (mut drawing, mut diagram_blocks) = (Vec::new(), 0);
        let preview = (!plain && is_markdown(&path)).then(|| {
            let prepared =
                diagrams.prepare(&text, mermaid::dark(cx), mermaid::ready_cli(cx).as_ref());
            (drawing, diagram_blocks) = (prepared.jobs, prepared.blocks);
            cx.new(|cx| TextViewState::markdown(&prepared.text, cx))
        });
        let svg_bytes = (!plain && image_kind(&path).is_some_and(ImageKind::is_svg))
            .then(|| text.as_bytes().to_vec());
        let editor = cx.new(|cx| {
            let state = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false);
            match token {
                Some(lang) => state.language(lang),
                None => state,
            }
            .default_value(text)
        });
        self.meta.lines = Some(rope_lines(editor.read(cx).text()));
        self.edit = Some(Editing {
            saved: editor.read(cx).text().clone(),
            dirty: stamp.is_none(),
            stamp,
            saving: false,
            just_saved: false,
            banner: None,
            _changes: cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_dirty(cx);
                    this.schedule_preview(cx);
                }
            }),
            _poll: Self::watch(path.clone(), asked, window, cx),
            _flash: Task::ready(()),
        });
        self.release_images(cx);
        self.svg = svg_bytes.and_then(|bytes| {
            let state = ImageState::try_from_bytes(ImageKind::Svg, bytes).ok()?;
            self.meta.dimensions = state.dims;
            self.meta.language = ImageKind::Svg.label();
            Some(SvgPreview {
                mode: SvgMode::Preview,
                state,
                _debounce: Task::ready(()),
                _focus: cx.on_focus(&self.focus, window, |this, window, cx| {
                    this.focus_body(window, cx)
                }),
                _blur: cx.on_blur(&self.focus, window, |this, _, cx| this.clear_space_pan(cx)),
            })
        });
        self.markdown = preview.map(|preview| Markdown {
            mode: MdMode::last(),
            preview,
            dir: path.parent().unwrap_or(Path::new("")).into(),
            images: Arc::default(),
            diagrams,
            mdx: path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("mdx")),
            mirrored: None,
            restore: Rc::default(),
            measured_at: Rc::default(),
            _debounce: Task::ready(()),
            _scroll: cx.observe(&editor, |this, _, cx| this.mirror_scroll(cx)),
            _focus: cx.on_focus(&self.focus, window, |this, window, cx| {
                this.focus_body(window, cx)
            }),
            diagram_blocks,
            // The renderer installed (or failed): draw, or say why.
            _renderer: cx.observe_global::<mermaid::RendererState>(|this, cx| {
                this.sync_preview(cx);
                cx.notify();
            }),
        });
        self.body = Body::Code(editor);
        self.draw_diagrams(drawing, cx);
    }

    // Bind ⌘S (Ctrl+S elsewhere) to saving the focused file pane.
    crate::app::shortcuts::define_shortcuts! {
        bind_keys, shortcut_catalog;
        ("File editor", "Save file", if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" }, Save, Some(CONTEXT)),
    }

    /// Show `git diff HEAD -- path` for a file in the repository at `root`
    /// (`path` may be absolute or relative to `root`). Untracked files show
    /// whole as added.
    pub fn diff(root: PathBuf, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::patch_view(root, path, None, window, cx)
    }

    /// Show what `commit` changed in a file, against `parent` (its first
    /// parent; `None` for a root commit).
    pub fn commit_diff(
        root: PathBuf,
        path: PathBuf,
        commit: String,
        parent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::patch_view(root, path, Some((commit, parent)), window, cx)
    }

    fn patch_view(
        root: PathBuf,
        path: PathBuf,
        commit: Option<(String, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let abs = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        let rel = abs.strip_prefix(&root).unwrap_or(&abs).to_path_buf();
        let rel_text = rel.to_string_lossy().replace('\\', "/");
        let crumbs = match rel_text.rsplit_once('/') {
            Some((dir, leaf)) => (format!("{dir}/"), leaf.to_string()),
            None => (String::new(), rel_text.clone()),
        };
        let short = commit
            .as_ref()
            .map(|(hash, _)| hash.get(..7).unwrap_or(hash).to_string());
        let mut this = Self {
            meta: Meta {
                language: language(&abs).1,
                size: std::fs::metadata(&abs).ok().map(|m| m.len()),
                ..Meta::default()
            },
            path: abs,
            crumbs,
            diff: true,
            patch: Some(PatchSource {
                root,
                rel: rel_text,
                commit,
            }),
            commit: short,
            body: Body::Loading,
            edit: None,
            markdown: None,
            svg: None,
            focus: cx.focus_handle(),
            header_width: Rc::default(),
            diff_mode: DiffMode::Unified,
            diff_wrap: None,
        };
        this.load_diff(false, window, cx);
        this
    }

    /// Run git and parse its patch off the UI thread, then show it; `asked`
    /// once the user chose to load it past its soft size limit.
    fn load_diff(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.patch.clone() else {
            return;
        };
        let abs = self.path.clone();
        self.body = Body::Loading;
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let PatchSource { root, rel, commit } = source;
                    let patch = match commit {
                        Some((hash, parent)) => {
                            load_commit_patch(&root, &abs, &hash, parent.as_deref(), asked)
                        }
                        None => load_patch(&root, &abs, &rel, asked),
                    }?;
                    Ok((parse_patch(&patch)?, patch.len() as u64))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let focused = this.focus.contains_focused(window, cx);
                this.install_patch(loaded, cx);
                if asked {
                    this.refocus(focused, window, cx);
                }
            });
        })
        .detach();
    }

    /// Over a soft size limit, the notice's button: load it all the same.
    fn load_anyway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff {
            self.load_diff(true, window, cx);
        } else {
            self.load_file_anyway(window, cx);
        }
        cx.notify();
    }

    /// The tab title: the file name, marked for diffs and unsaved edits.
    pub fn title(&self) -> SharedString {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string());
        if let Some(short) = &self.commit {
            format!("{name} · {short}").into()
        } else if self.diff {
            format!("{name} · diff").into()
        } else if self.edit.as_ref().is_some_and(|e| e.dirty) {
            format!("{name} •").into()
        } else {
            name.into()
        }
    }

    /// Put the cursor at the start of `line` (1-based), scrolled into view.
    pub fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Code(editor) = &self.body {
            let row = line.saturating_sub(1);
            editor.update(cx, |state, cx| {
                state.set_cursor_position(
                    gpui_kit::component::input::Position::new(row, 0),
                    window,
                    cx,
                )
            });
        }
    }

    /// Edits not yet written to disk; closing the pane would lose them.
    pub fn has_unsaved(&self) -> bool {
        self.edit.as_ref().is_some_and(|e| e.dirty)
    }

    /// How a diff shows its sides (see [`Self::set_diff_mode`]).
    pub fn diff_mode(&self) -> DiffMode {
        self.diff_mode
    }

    /// Show a diff's sides apart (Split) or in one column (Unified).
    pub fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.diff_mode = mode;
        if let Body::Diff(state) = &self.body {
            state.update(cx, |state, cx| state.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// Whether long diff lines wrap (see `diff_wrap`).
    fn diff_wraps(&self) -> bool {
        self.diff_wrap.unwrap_or(self.diff_mode == DiffMode::Split)
    }

    /// Show a parsed patch of `size` bytes, without syntax colors when it's
    /// too large for them, or the notice that took its place.
    fn install_patch(&mut self, loaded: Result<(DiffFile, u64), Notice>, cx: &mut Context<Self>) {
        match loaded {
            Ok((file, size)) => {
                self.meta.change = Some((
                    status_label(file.status()),
                    file.additions(),
                    file.deletions(),
                ));
                self.meta.plain = !preview::colors(size);
                let file = if self.meta.plain {
                    file.with_language("text")
                } else {
                    file
                };
                let mode = self.diff_mode;
                self.body = Body::Diff(cx.new(|cx| DiffState::new([file], cx).with_mode(mode)));
            }
            Err(notice) => self.show_notice(notice, cx),
        }
        cx.notify();
    }

    /// Check the file for outside writes while the window is in front: a
    /// cheap stat off the UI thread, and a read only when it changed. Panes
    /// without focus (maybe not even on screen) are checked less often.
    /// `asked` reads past the soft size limit, as the file was first loaded.
    fn watch(path: PathBuf, asked: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let mut checked = Instant::now();
            loop {
                cx.background_executor().timer(POLL).await;
                crate::shared::diagnostics::tick();
                let Ok(due) = this.update_in(cx, |this, window, cx| {
                    let every = if this.focus.contains_focused(window, cx) {
                        POLL
                    } else {
                        POLL_UNFOCUSED
                    };
                    window.is_window_active()
                        && checked.elapsed() >= every
                        && this.edit.as_ref().is_some_and(|e| !e.saving)
                }) else {
                    break;
                };
                if !due {
                    continue;
                }
                checked = Instant::now();
                let job_path = path.clone();
                let stamp = cx
                    .background_executor()
                    .spawn(async move { stamp_of(&job_path) })
                    .await;
                let Ok(changed) = this.update(cx, |this, _| {
                    this.edit
                        .as_ref()
                        .is_some_and(|e| !e.saving && e.stamp != stamp)
                }) else {
                    break;
                };
                if !changed {
                    continue;
                }
                let job_path = path.clone();
                let disk = cx
                    .background_executor()
                    .spawn(async move { stamp.map(|_| read_text(&job_path, asked)) })
                    .await;
                if this
                    .update_in(cx, |this, window, cx| {
                        this.on_disk_change(stamp, disk, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    /// Apply an outside write: `disk` is `None` when the file is gone, and a
    /// notice when it can no longer be shown as text (the buffer is kept).
    fn on_disk_change(
        &mut self,
        stamp: Option<Stamp>,
        disk: Option<Result<(String, u64), Notice>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Body::Code(editor), Some(edit)) = (&self.body, self.edit.as_mut()) else {
            return;
        };
        // A save started meanwhile: its own stamp wins.
        if edit.saving {
            return;
        }
        edit.stamp = stamp;
        match disk {
            None => edit.banner = Some(Banner::Deleted),
            Some(Err(_)) => {}
            Some(Ok((text, size))) => {
                self.meta.size = Some(size);
                if matches!(edit.banner, Some(Banner::Deleted | Banner::Conflict(_))) {
                    edit.banner = None;
                }
                let buffer = editor.read(cx).text();
                match outside_write(&text, &edit.saved, buffer) {
                    Outside::Same => {}
                    Outside::Adopt => edit.saved = buffer.clone(),
                    Outside::Reload => {
                        replace_buffer(editor, text, window, cx);
                        edit.saved = editor.read(cx).text().clone();
                    }
                    Outside::Conflict => edit.banner = Some(Banner::Conflict(text)),
                }
            }
        }
        self.refresh_dirty(cx);
        if self
            .svg
            .as_ref()
            .is_some_and(|s| s.mode == SvgMode::Preview)
        {
            self.sync_svg_preview(cx);
        } else {
            self.schedule_preview(cx);
        }
    }

    /// Recompute the dirty flag and line count from the buffer.
    fn refresh_dirty(&mut self, cx: &mut Context<Self>) {
        let (Body::Code(editor), Some(edit)) = (&self.body, self.edit.as_mut()) else {
            return;
        };
        let buffer = editor.read(cx).text();
        edit.dirty = edit.stamp.is_none() || *buffer != edit.saved;
        self.meta.lines = Some(rope_lines(buffer));
        cx.notify();
    }

    /// Write the buffer to disk off the UI thread.
    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        let (Body::Code(editor), Some(edit)) = (&self.body, self.edit.as_mut()) else {
            return;
        };
        if edit.saving || !edit.dirty {
            return;
        }
        // Saving answers every banner: it keeps these edits over the disk.
        edit.banner = None;
        edit.saving = true;
        let text = editor.read(cx).text().clone();
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let job_text = text.clone();
            let result = cx
                .background_executor()
                .spawn(async move { save_rope(&path, &job_text) })
                .await;
            let _ = this.update(cx, |this, cx| this.finish_save(text, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_save(
        &mut self,
        text: Rope,
        result: io::Result<Option<Stamp>>,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        edit.saving = false;
        match result {
            Ok(stamp) => {
                self.meta.size = Some(text.len() as u64);
                edit.saved = text;
                edit.stamp = stamp;
                edit.just_saved = true;
                edit._flash = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SAVED_FLASH).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(edit) = this.edit.as_mut() {
                            edit.just_saved = false;
                        }
                        cx.notify();
                    });
                });
            }
            Err(err) => {
                edit.just_saved = false;
                edit.banner = Some(Banner::SaveFailed(err.to_string().into()));
            }
        }
        self.refresh_dirty(cx);
    }

    /// Conflict banner: drop the edits for the file on disk.
    fn reload_from_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Body::Code(editor), Some(edit)) = (&self.body, self.edit.as_mut()) else {
            return;
        };
        let Some(Banner::Conflict(text)) = edit.banner.take() else {
            return;
        };
        replace_buffer(editor, text, window, cx);
        edit.saved = editor.read(cx).text().clone();
        self.refresh_dirty(cx);
        if self
            .svg
            .as_ref()
            .is_some_and(|s| s.mode == SvgMode::Preview)
        {
            self.sync_svg_preview(cx);
        } else {
            self.schedule_preview(cx);
        }
    }

    /// Conflict banner: keep editing; the disk text becomes the baseline, so
    /// the buffer stays dirty until saved over it.
    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        if let Some(Banner::Conflict(text)) = edit.banner.take() {
            edit.saved = Rope::from(text.as_str());
        }
        self.refresh_dirty(cx);
    }

    fn dismiss_banner(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.edit.as_mut() {
            edit.banner = None;
        }
        cx.notify();
    }

    /// Re-render the preview once typing pauses; nothing while it is hidden.
    fn schedule_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(md) = self.markdown.as_mut().filter(|m| m.mode != MdMode::Edit) {
            md._debounce = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PREVIEW_DEBOUNCE).await;
                let _ = this.update(cx, |this, cx| this.sync_preview(cx));
            });
            return;
        }
        if let Some(svg) = self.svg.as_mut().filter(|s| s.mode == SvgMode::Preview) {
            svg._debounce = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PREVIEW_DEBOUNCE).await;
                let _ = this.update(cx, |this, cx| {
                    this.sync_svg_preview(cx);
                    cx.notify();
                });
            });
        }
    }

    /// Hand the buffer, unsaved edits included, to the preview.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let (Body::Code(editor), Some(md)) = (&self.body, self.markdown.as_mut()) else {
            return;
        };
        let text = editor.read(cx).text().to_string();
        let prepared =
            md.diagrams
                .prepare(&text, mermaid::dark(cx), mermaid::ready_cli(cx).as_ref());
        md.diagram_blocks = prepared.blocks;
        let list = md.preview.read(cx).list_state().clone();
        md.restore
            .set(Some((list.logical_scroll_top(), list.item_count())));
        md.preview
            .update(cx, |state, cx| state.set_text(&prepared.text, cx));
        self.draw_diagrams(prepared.jobs, cx);
    }

    /// Draw `jobs` off the UI thread, then show them.
    fn draw_diagrams(&mut self, jobs: Vec<mermaid::Job>, cx: &mut Context<Self>) {
        let Some(diagrams) = self.markdown.as_ref().map(|md| md.diagrams.clone()) else {
            return;
        };
        if jobs.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let drawn = cx
                .background_executor()
                .spawn(async move {
                    for job in &jobs {
                        diagrams.finish(job, mermaid::draw(job));
                    }
                })
                .await;
            let () = drawn;
            let _ = this.update(cx, |this, cx| this.sync_preview(cx));
        })
        .detach();
    }

    fn set_mode(&mut self, mode: MdMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(md) = self.markdown.as_mut() else {
            return;
        };
        LAST_MD_MODE.store(mode.index() as u8, Ordering::Relaxed);
        if md.mode == mode {
            return;
        }
        md.mode = mode;
        md.mirrored = None;
        if mode != MdMode::Edit {
            self.sync_preview(cx);
        }
        self.focus_body(window, cx);
        cx.notify();
    }

    /// Focus what takes keys in the current mode: the editor, or the pane
    /// itself while only the preview shows, so ⌘S still reaches it.
    fn focus_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.body, self.markdown.as_ref(), self.svg.as_ref()) {
            (Body::Code(editor), Some(md), _) if md.mode != MdMode::Preview => {
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
            (Body::Code(editor), _, Some(svg)) if svg.mode == SvgMode::Source => {
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
            _ => self.focus.focus(window, cx),
        }
    }

    fn sync_svg_preview(&mut self, cx: &mut Context<Self>) {
        let (Body::Code(editor), Some(svg)) = (&self.body, self.svg.as_mut()) else {
            return;
        };
        let bytes = editor.read(cx).text().to_string().into_bytes();
        let zoom = svg.state.zoom;
        let viewport = svg.state.viewport.clone();
        if let Ok(mut next) = ImageState::try_from_bytes(ImageKind::Svg, bytes) {
            next.zoom = zoom;
            next.viewport = viewport;
            self.meta.dimensions = next.dims;
            let prev = std::mem::replace(&mut svg.state, next);
            prev.image.remove_asset(cx);
        }
    }

    fn clear_space_pan(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Body::Image(state) = &mut self.body
            && (state.space_pan || state.pan_anchor.is_some())
        {
            state.space_pan = false;
            state.pan_anchor = None;
            changed = true;
        }
        if let Some(svg) = self.svg.as_mut()
            && (svg.state.space_pan || svg.state.pan_anchor.is_some())
        {
            svg.state.space_pan = false;
            svg.state.pan_anchor = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn set_svg_mode(&mut self, mode: SvgMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(svg) = self.svg.as_mut() else {
            return;
        };
        if svg.mode == mode {
            return;
        }
        svg.mode = mode;
        svg.state.space_pan = false;
        svg.state.pan_anchor = None;
        if mode == SvgMode::Preview {
            self.sync_svg_preview(cx);
        }
        self.focus_body(window, cx);
        cx.notify();
    }

    fn image_state_mut(&mut self) -> Option<&mut ImageState> {
        match (&mut self.body, self.svg.as_mut()) {
            (Body::Image(state), _) => Some(state),
            (_, Some(svg)) if svg.mode == SvgMode::Preview => Some(&mut svg.state),
            _ => None,
        }
    }

    fn set_image_zoom(&mut self, zoom: ImageZoom, cx: &mut Context<Self>) {
        if let Some(state) = self.image_state_mut() {
            state.zoom = zoom;
            cx.notify();
        }
    }

    fn step_image_zoom(&mut self, zoom_in: bool, window: &Window, cx: &mut Context<Self>) {
        let padding = f32::from(rems(2.).to_pixels(window.rem_size()));
        if let Some(state) = self.image_state_mut() {
            let effective = state
                .zoom
                .effective(state.dims, state.viewport.get(), padding);
            state.zoom = if zoom_in {
                state.zoom.zoom_in(effective)
            } else {
                state.zoom.zoom_out(effective)
            };
            cx.notify();
        }
    }

    fn zoom_image_by(&mut self, factor: f32, window: &Window, cx: &mut Context<Self>) {
        let padding = f32::from(rems(2.).to_pixels(window.rem_size()));
        if let Some(state) = self.image_state_mut() {
            let effective = state
                .zoom
                .effective(state.dims, state.viewport.get(), padding);
            state.zoom = state.zoom.scale_by(effective, factor);
            cx.notify();
        }
    }

    /// Split mode: scroll the preview to the same share of the document as
    /// the editor. One way: the preview still scrolls on its own, until the
    /// editor next moves.
    fn mirror_scroll(&mut self, cx: &mut Context<Self>) {
        let (Body::Code(editor), Some(md)) = (&self.body, self.markdown.as_mut()) else {
            return;
        };
        if md.mode != MdMode::Split {
            return;
        }
        let state = editor.read(cx);
        let top = -state.scroll_offset().y;
        if md.mirrored == Some(top) {
            return;
        }
        let (Some(line), Some(rows)) = (state.line_height(), state.visible_row_range()) else {
            return;
        };
        let share = scroll_share(
            f32::from(top) / f32::from(line),
            rope_lines(state.text()),
            rows.len(),
        );
        let list = md.preview.read(cx).list_state().clone();
        let max = list.max_offset_for_scrollbar().y;
        // Not laid out yet: try again on the editor's next update.
        if max <= px(0.) {
            return;
        }
        md.mirrored = Some(top);
        list.set_offset_from_scrollbar(point(px(0.), -(max * share)));
        md.preview.update(cx, |_, cx| cx.notify());
    }

    /// The rendered buffer, scrolling on its own.
    /// Links to another Markdown file open in this pane: `pane` is this
    /// view, focused first so the action reaches the workspace through it.
    fn render_preview(md: &Markdown, pane: &(FocusHandle, EntityId), cx: &App) -> Div {
        let restore = md.restore.clone();
        let measured_at = md.measured_at.clone();
        let list = md.preview.read(cx).list_state().clone();
        let image_dir = md.dir.clone();
        let images = md.images.clone();
        let diagrams = md.diagrams.clone();
        let link_dir = md.dir.clone();
        // Front matter (title, owner, sources…) shows as a small description
        // list instead of a run-on paragraph.
        let view = TextView::new(&md.preview)
            .markdown_extensions(MarkdownExtensions::default().frontmatter())
            .plugin(FrontmatterPlugin::new())
            .scrollable(true)
            .selectable(true)
            .stream_fade(false)
            .image_source(move |uri| {
                diagrams
                    .image(uri)
                    .unwrap_or_else(|| image_source(&image_dir, &images, uri))
            })
            .on_link_click({
                let (focus, pane) = pane.clone();
                move |url, _, window, cx| open_link(&link_dir, url, &focus, pane, window, cx)
            });
        let view = if md.mdx { view.markdown_mdx() } else { view };
        div()
            .relative()
            .size_full()
            .text_size(rems(14. / 16.))
            .text_color(ui::fg())
            // Ahead of the text in prepaint order: it runs once a re-parse
            // has reset the list, or the interface size has changed, and
            // before the list lays out again.
            .child(
                canvas(
                    move |_, window, _| {
                        let rem = window.rem_size();
                        if measured_at.replace(Some(rem)).is_some_and(|was| was != rem) {
                            list.remeasure();
                        }
                        restore_scroll(&restore, &list)
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(diagram_banner(md, cx), |d, banner| d.child(banner))
            .child(view.px_6().py_4())
    }

    fn render_image_canvas(
        &self,
        state: &ImageState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let viewport = state.viewport.clone();
        let scroll = state.scroll.clone();
        let view = cx.entity_id();
        let vp_size = viewport.get();
        let padding = f32::from(rems(2.).to_pixels(window.rem_size()));
        let effective = state.zoom.effective(state.dims, vp_size, padding);
        let percent = state.zoom.display_percent(effective);
        let is_fit = matches!(state.zoom, ImageZoom::Fit);
        let cursor = if state.pan_anchor.is_some() {
            Some(CursorStyle::ClosedHand)
        } else if state.space_pan {
            Some(CursorStyle::OpenHand)
        } else {
            None
        };
        let image = img(ImageSource::Image(state.image.clone())).object_fit(ObjectFit::Contain);
        let image = match state.dims {
            Some((w, h)) => image
                .flex_none()
                .w(px(w as f32 * effective))
                .h(px(h as f32 * effective)),
            None if is_fit => image.size_full(),
            None => {
                let base_w = if vp_size.0 > padding {
                    vp_size.0 - padding
                } else {
                    320.0
                };
                let base_h = if vp_size.1 > padding {
                    vp_size.1 - padding
                } else {
                    240.0
                };
                image
                    .flex_none()
                    .w(px(base_w * effective))
                    .h(px(base_h * effective))
            }
        };

        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when_some(cursor, |d, cursor| d.cursor(cursor))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if event.modifiers.control || event.modifiers.platform {
                    let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
                    if dy.abs() <= f32::EPSILON {
                        return;
                    }
                    let factor = (1.0 + dy / 240.0).clamp(0.5, 2.0);
                    this.zoom_image_by(factor, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if let Some(state) = this.image_state_mut()
                        && state.space_pan
                    {
                        let offset = state.scroll.offset();
                        state.pan_anchor = Some((event.position, offset));
                        cx.notify();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some(state) = this.image_state_mut()
                    && let Some((start_pos, start_offset)) = state.pan_anchor
                {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let delta = event.position - start_pos;
                        state.scroll.set_offset(start_offset + delta);
                        cx.notify();
                    } else {
                        state.pan_anchor = None;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(state) = this.image_state_mut()
                        && state.pan_anchor.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        let (old_w, old_h) = viewport.get();
                        if (w - old_w).abs() > 1.0 || (h - old_h).abs() > 1.0 {
                            viewport.set((w, h));
                            cx.notify(view);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .id("file-view-image-scroll")
                    .track_scroll(&scroll)
                    .size_full()
                    .overflow_scroll()
                    .p_4()
                    .flex()
                    .child(image.m_auto()),
            )
            .child(
                div()
                    .absolute()
                    .right_3()
                    .bottom_3()
                    .child(
                        ui::card()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py_1()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new("file-image-zoom-out")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::Minus))
                                    .tooltip("Zoom out")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.step_image_zoom(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("file-image-zoom-actual")
                                    .ghost()
                                    .xsmall()
                                    .selected(matches!(state.zoom, ImageZoom::Scale(s) if (s - 1.0).abs() < 0.01))
                                    .label(format!("{percent}%"))
                                    .tooltip("Actual size (100%)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_image_zoom(ImageZoom::Scale(1.0), cx)
                                    })),
                            )
                            .child(
                                Button::new("file-image-zoom-fit")
                                    .ghost()
                                    .xsmall()
                                    .selected(is_fit)
                                    .label("Fit")
                                    .tooltip("Fit to pane")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_image_zoom(ImageZoom::Fit, cx)
                                    })),
                            )
                            .child(
                                Button::new("file-image-zoom-in")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::Plus))
                                    .tooltip("Zoom in")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.step_image_zoom(true, window, cx)
                                    })),
                            ),
                    ),
            )
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, tint) = file_icon(&self.crumbs.1);
        let mut facts = Vec::new();
        if let Some((w, h)) = self.meta.dimensions.filter(|&(w, h)| w > 0 && h > 0) {
            facts.push(format!("{w} × {h}"));
        }
        if let Some(size) = self.meta.size {
            facts.push(human_size(size));
        }
        if let Some(lines) = self.meta.lines {
            facts.push(format!(
                "{lines} {}",
                if lines == 1 { "line" } else { "lines" }
            ));
        }
        let facts = facts.join(" · ");

        // Work in logical units at 100% interface size. The fixed actions
        // get their own budget before the mode selector and metadata.
        let chars = |s: &str| s.chars().count() as f32;
        let unit = f32::from(rems(1. / 16.).to_pixels(window.rem_size()));
        let available = self.header_width.get() / unit;
        let edit = self.edit.as_ref();
        let dirty = edit.is_some_and(|e| e.dirty);
        let saving = edit.is_some_and(|e| e.saving);
        let just_saved = edit.is_some_and(|e| e.just_saved) && !dirty;
        let mode = self.markdown.as_ref().map(|m| m.mode);
        let svg_mode = self.svg.as_ref().map(|s| s.mode);
        let diff_mode = matches!(self.body, Body::Diff(_)).then_some(self.diff_mode);
        let toggle_labels: &[&str] = match (mode, svg_mode, diff_mode) {
            (Some(_), _, _) => &MdMode::LABELS,
            (None, Some(_), _) => &SvgMode::LABELS,
            (None, None, Some(_)) => &DIFF_LABELS,
            (None, None, None) => &[],
        };
        let has_mode = !toggle_labels.is_empty();
        // Include conservative room for xsmall buttons and their gaps.
        // The compact mode menu and diff wrapping control remain usable.
        let action_count = 2
            + usize::from(edit.is_some())
            + usize::from(has_mode)
            + usize::from(diff_mode.is_some());
        let reserved = 32. + 8. + action_count as f32 * 32.;
        let stacked = needs_action_row(available, reserved, 56.);
        let name_width =
            (chars(&self.crumbs.1) * 7.6).max(56.) + 22. + if dirty { 13. } else { 0. };
        let mut budget = HeaderBudget::new(available, reserved + name_width);
        let full_mode_width = toggle_labels
            .iter()
            .map(|label| chars(label) * 7.5 + 24.)
            .sum::<f32>()
            + 14.;
        let full_mode = has_mode && !stacked && budget.take((full_mode_width - 28.).max(0.));
        let chip_label = if self.meta.plain {
            PLAIN_NOTE
        } else {
            self.meta.language
        };
        let show_saved = !stacked && just_saved && budget.take(66.);
        let show_change = !stacked
            && self.meta.change.is_some_and(|(status, added, removed)| {
                let counts = format!("+{added} −{removed}");
                budget.take(chars(&counts) * 7. + chars(status) * 6. + 42.)
            });
        let show_language = !stacked && budget.take(chars(chip_label) * 6. + 24.);
        let show_facts = !stacked && !facts.is_empty() && budget.take(chars(&facts) * 6.6 + 8.);
        let show_prefix = !stacked && budget.take((chars(&self.crumbs.0) * 6.8).min(90.) + 8.);
        // The keys bound to Save right now, as the hint and tooltip name them.
        let save_keys = ui::action_keys(&Save, Some(CONTEXT), cx);
        let show_hint = !stacked
            && dirty
            && save_keys
                .as_ref()
                .is_some_and(|keys| budget.take(chars(keys) * 7. + 8.));

        let path = self.path.clone();
        let width = self.header_width.clone();
        let view = cx.entity_id();
        let title = h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .overflow_hidden()
            .child(Icon::new(icon).small().text_color(tint))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .when(show_prefix, |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .max_w(rems(90. / 16.))
                                .truncate()
                                .text_size(rems(12.5 / 16.))
                                .text_color(ui::faint())
                                .child(self.crumbs.0.clone()),
                        )
                    })
                    .child(
                        div()
                            .id("file-view-name")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(13. / 16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .tooltip({
                                let full_path = self.path.display().to_string();
                                move |window, cx| ui::tooltip(full_path.clone()).build(window, cx)
                            })
                            .child(self.crumbs.1.clone()),
                    )
                    .when(dirty, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .ml_1p5()
                                .size(rems(7. / 16.))
                                .rounded_full()
                                .bg(ui::accent()),
                        )
                    }),
            )
            .when_some(
                self.meta.change.filter(|_| show_change),
                |d, (status, added, removed)| {
                    d.child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .font_family(ui::mono())
                            .text_size(ui::code_rems(11.5))
                            .when(added > 0, |d| {
                                d.child(div().text_color(ui::success()).child(format!("+{added}")))
                            })
                            .when(removed > 0, |d| {
                                d.child(div().text_color(ui::danger()).child(format!("−{removed}")))
                            }),
                    )
                    .child(ui::chip(status, status_tint(status)).flex_none())
                },
            )
            .when(show_facts, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::muted())
                        .child(facts),
                )
            })
            .when(show_language && !self.meta.plain, |d| {
                d.child(ui::chip(self.meta.language, ui::info()).flex_none())
            })
            .when(show_language && self.meta.plain, |d| {
                d.child(
                    ui::chip(PLAIN_NOTE, ui::muted())
                        .id("file-view-plain")
                        .flex_none()
                        .tooltip(|window, cx| {
                            ui::tooltip(format!(
                                "Syntax colors are off for content over {}",
                                human_size(preview::COLOR_LIMIT)
                            ))
                            .build(window, cx)
                        }),
                )
            })
            .when(show_saved, |d| {
                d.child(ui::appear(
                    "file-view-saved",
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::success())
                        .child(Icon::new(IconName::Check).xsmall())
                        .child("Saved"),
                ))
            })
            .when_some(save_keys.filter(|_| show_hint), |d, keys| {
                d.child(
                    div()
                        .flex_none()
                        .font_family(ui::mono())
                        .text_size(ui::code_rems(11.5))
                        .text_color(ui::faint())
                        .child(keys),
                )
            });

        let actions = ui::header_actions()
            .when_some(mode, |d, mode| {
                let view = cx.entity().downgrade();
                d.child(ui::adaptive_segmented(
                    "file-view-mode",
                    &MdMode::LABELS,
                    Some(mode.index()),
                    !full_mode,
                    move |ix, window, cx| {
                        if let Some(&mode) = MdMode::ALL.get(*ix) {
                            let _ = view.update(cx, |this, cx| this.set_mode(mode, window, cx));
                        }
                    },
                ))
            })
            .when_some(svg_mode, |d, mode| {
                let view = cx.entity().downgrade();
                d.child(ui::adaptive_segmented(
                    "file-view-svg-mode",
                    &SvgMode::LABELS,
                    Some(mode.index()),
                    !full_mode,
                    move |ix, window, cx| {
                        if let Some(&mode) = SvgMode::ALL.get(*ix) {
                            let _ = view.update(cx, |this, cx| this.set_svg_mode(mode, window, cx));
                        }
                    },
                ))
            })
            .when_some(diff_mode, |d, current| {
                let view = cx.entity().downgrade();
                d.child(ui::adaptive_segmented(
                    "file-view-diff-mode",
                    &DIFF_LABELS,
                    DIFF_MODES.iter().position(|m| *m == current),
                    !full_mode,
                    move |ix, _, cx| {
                        if let Some(&mode) = DIFF_MODES.get(*ix) {
                            let _ = view.update(cx, |this, cx| this.set_diff_mode(mode, cx));
                        }
                    },
                ))
            })
            .when(diff_mode.is_some(), |d| {
                let wraps = self.diff_wraps();
                d.child(
                    Button::new("file-view-diff-wrap")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::TextWrap))
                        .selected(wraps)
                        .tooltip(if wraps {
                            "Don't wrap long lines (scroll sideways)"
                        } else {
                            "Wrap long lines"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.diff_wrap = Some(!wraps);
                            cx.notify();
                        })),
                )
            })
            .when(edit.is_some(), |d| {
                d.child(
                    Button::new("file-view-save")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Save))
                        .tooltip(ui::with_action_keys("Save", &Save, Some(CONTEXT), cx))
                        .loading(saving)
                        .disabled(!dirty || saving)
                        .on_click(cx.listener(|this, _, window, cx| this.save(&Save, window, cx))),
                )
            })
            .child(
                Button::new("file-view-reveal")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ExternalLink))
                    .tooltip("Open with default app")
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_with_system(&path))),
            )
            .child({
                let view = cx.entity_id();
                Button::new("file-view-close")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip("Close pane")
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(CloseViewer { pane: view }), cx)
                    })
            });

        // Measure the entire header, not a child whose width changes as
        // controls are compacted. The action group is never inside a clip.
        v_flex()
            .relative()
            .flex_none()
            .w_full()
            .min_w_0()
            .px_4()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let w = f32::from(bounds.size.width);
                        if (w - width.get()).abs() > 1. {
                            width.set(w);
                            cx.notify(view);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(if stacked {
                v_flex()
                    .gap_1()
                    .py_1()
                    .child(title.flex_none().w_full())
                    .child(actions.w_full().flex_wrap().justify_end())
                    .into_any_element()
            } else {
                h_flex()
                    .h(rems(38. / 16.))
                    .gap_2()
                    .child(title)
                    .child(actions)
                    .into_any_element()
            })
    }

    /// The outside-write or save-error notice above the buffer, tinted, with
    /// its answers.
    fn render_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let banner = self.edit.as_ref()?.banner.as_ref()?;
        let action = |id: &'static str, label: &'static str, tooltip: &'static str| {
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .tooltip(tooltip)
        };
        let (tint, icon, title, detail, actions): (_, _, _, SharedString, Vec<Button>) =
            match banner {
                Banner::Conflict(_) => (
                    ui::warning(),
                    IconName::TriangleAlert,
                    "Changed on disk",
                    "This file was changed outside the editor while you had unsaved edits.".into(),
                    vec![
                        action(
                            "file-view-reload",
                            "Reload",
                            "Discard your edits and load the file from disk",
                        )
                        .icon(Icon::new(IconName::RefreshCw))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.reload_from_disk(window, cx)),
                        ),
                        action(
                            "file-view-keep",
                            "Keep mine",
                            "Keep your edits; saving overwrites the file on disk",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))),
                    ],
                ),
                Banner::Deleted => (
                    ui::warning(),
                    IconName::TriangleAlert,
                    "Deleted on disk",
                    match ui::action_keys(&Save, Some(CONTEXT), cx) {
                        Some(keys) => format!("Save ({keys}) to write it back."),
                        None => "Save to write it back.".into(),
                    }
                    .into(),
                    vec![
                        action("file-view-dismiss", "Dismiss", "Hide this notice")
                            .on_click(cx.listener(|this, _, _, cx| this.dismiss_banner(cx))),
                    ],
                ),
                Banner::SaveFailed(err) => (
                    ui::danger(),
                    IconName::CircleAlert,
                    "Couldn't save",
                    err.clone(),
                    vec![
                        action("file-view-dismiss", "Dismiss", "Hide this notice")
                            .on_click(cx.listener(|this, _, _, cx| this.dismiss_banner(cx))),
                    ],
                ),
            };
        Some(
            h_flex()
                .flex_none()
                .mx_3()
                .mb_2()
                .px_3()
                .py_1p5()
                .gap_2()
                .rounded_lg()
                .bg(tint.opacity(0.10))
                .child(Icon::new(icon).small().text_color(tint))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .text_size(rems(12.5 / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(title),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(12. / 16.))
                                .text_color(ui::muted())
                                .child(detail),
                        ),
                )
                .children(actions),
        )
    }
}

impl Focusable for FileView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.body {
            // The pane itself, so the mode decides where focus lands.
            Body::Code(_) if self.markdown.is_some() || self.svg.is_some() => self.focus.clone(),
            Body::Code(editor) => editor.focus_handle(cx),
            Body::Diff(state) => state.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

impl Render for FileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = (self.focus.clone(), cx.entity_id());
        let body = match &self.body {
            Body::Loading => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(Spinner::new().small().color(ui::muted()))
                .into_any_element(),
            Body::Code(editor) => {
                let code = || {
                    Editor::new(editor)
                        .appearance(false)
                        .font_family(ui::mono())
                        .text_size(ui::code_rems(12.5))
                        .size_full()
                };
                match (self.markdown.as_ref(), self.svg.as_ref()) {
                    (Some(md), _) if md.mode == MdMode::Preview => {
                        Self::render_preview(md, &pane, cx).into_any_element()
                    }
                    // Editor left, preview right on an inset tint, kept off
                    // the pane's edges.
                    (Some(md), _) if md.mode == MdMode::Split => h_flex()
                        .size_full()
                        .gap_2()
                        .child(div().flex_1().min_w_0().h_full().child(code()))
                        .child(
                            div().flex_1().min_w_0().h_full().pr_2().pb_2().child(
                                Self::render_preview(md, &pane, cx)
                                    .rounded_xl()
                                    .bg(ui::surface())
                                    .overflow_hidden(),
                            ),
                        )
                        .into_any_element(),
                    (_, Some(svg)) if svg.mode == SvgMode::Preview => self
                        .render_image_canvas(&svg.state, window, cx)
                        .into_any_element(),
                    _ => code().into_any_element(),
                }
            }
            Body::Image(state) => self
                .render_image_canvas(state, window, cx)
                .into_any_element(),
            Body::Diff(state) => Diff::new(state)
                .header_visible(false)
                .hover_highlight(DiffHoverHighlight::Line)
                // Side by side, each side wraps to its half of the pane:
                // unwrapped, the widest line sets both columns and pushes
                // the new side out of view.
                .soft_wrap(self.diff_wraps())
                .size_full()
                .into_any_element(),
            Body::Notice {
                icon,
                title,
                detail,
                load_anyway,
            } => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .p_6()
                .child(ui::appear(
                    "file-view-notice",
                    ui::card()
                        .items_center()
                        .gap_2()
                        .px_6()
                        .py_5()
                        .max_w(rems(420. / 16.))
                        .child(Icon::new(*icon).text_color(ui::faint()))
                        .child(
                            div()
                                .text_size(rems(14. / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(title.clone()),
                        )
                        .child(
                            div()
                                .text_size(rems(12. / 16.))
                                .text_color(ui::muted())
                                .text_center()
                                .child(detail.clone()),
                        )
                        .when(*load_anyway, |d| {
                            d.child(
                                div().mt_1().child(
                                    Button::new("file-view-load-anyway")
                                        .small()
                                        .outline()
                                        .label("Load anyway")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.load_anyway(window, cx)
                                        })),
                                ),
                            )
                        }),
                ))
                .into_any_element(),
        };
        let banner = self.render_banner(cx);
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::save))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "space"
                    && !event.keystroke.modifiers.modified()
                    && let Some(state) = this.image_state_mut()
                {
                    if !state.space_pan {
                        state.space_pan = true;
                        cx.notify();
                    }
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                if event.keystroke.key == "space" {
                    this.clear_space_pan(cx);
                }
            }))
            .size_full()
            .min_h_0()
            .child(self.render_header(window, cx))
            .when_some(banner, |d, banner| {
                d.child(ui::appear("file-view-banner", banner))
            })
            .child(div().flex_1().min_h_0().overflow_hidden().child(body))
    }
}

/// Why a file or diff shows a notice instead of content.
#[derive(Debug, Clone, PartialEq)]
struct Notice {
    icon: IconName,
    title: &'static str,
    detail: String,
    size: Option<u64>,
    /// Over a soft size limit: the notice offers to load it anyway.
    load_anyway: bool,
}

impl Notice {
    fn new(icon: IconName, title: &'static str, detail: impl Into<String>) -> Self {
        Self {
            icon,
            title,
            detail: detail.into(),
            size: None,
            load_anyway: false,
        }
    }

    /// Content of `size` bytes didn't load: over `limits`' soft one (the
    /// `kind` limit: preview, diff) it can still be asked for; over the hard
    /// one it can't.
    fn too_large(title: &'static str, kind: &str, size: u64, limits: Limits, fit: Fit) -> Self {
        let ask = fit == Fit::Ask;
        let detail = if ask {
            format!(
                "{} is over the {} {kind} limit.",
                human_size(size),
                human_size(limits.soft)
            )
        } else {
            format!(
                "{} is over {}, the most the app loads.",
                human_size(size),
                human_size(limits.hard)
            )
        };
        Self {
            load_anyway: ask,
            ..Self::new(IconName::TriangleAlert, title, detail)
        }
    }

    fn into_body(self) -> Body {
        Body::Notice {
            icon: self.icon,
            title: self.title.into(),
            detail: self.detail.into(),
            load_anyway: self.load_anyway,
        }
    }
}

fn image_kind(path: &Path) -> Option<ImageKind> {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(ImageKind::from_extension)
}

fn gpui_image_format(kind: ImageKind) -> ImageFormat {
    match kind {
        ImageKind::Png | ImageKind::Ico => ImageFormat::Png,
        ImageKind::Jpeg => ImageFormat::Jpeg,
        ImageKind::Webp => ImageFormat::Webp,
        ImageKind::Svg => ImageFormat::Svg,
    }
}

fn decode_ico_to_png(bytes: &[u8]) -> Result<(Vec<u8>, (u32, u32)), String> {
    let mut reader =
        image::ImageReader::with_format(io::Cursor::new(bytes), image::ImageFormat::Ico);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(image_viewer::MAX_DECODED_DIMENSION);
    limits.max_image_height = Some(image_viewer::MAX_DECODED_DIMENSION);
    limits.max_alloc = Some(image_viewer::MAX_DECODED_BYTES);
    reader.limits(limits);
    let img = reader.decode().map_err(|err| err.to_string())?;
    let dims = (img.width(), img.height());
    let mut out = Vec::new();
    img.write_to(&mut io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok((out, dims))
}

fn load_image_from_disk(
    path: &Path,
    kind: ImageKind,
    asked: bool,
) -> Result<PreparedImage, Notice> {
    let bytes = read_image_bytes(path, asked)?;
    PreparedImage::from_bytes(kind, bytes)
}

fn read_image_bytes(path: &Path, asked: bool) -> Result<Vec<u8>, Notice> {
    let unreadable = |e: std::io::Error| {
        Notice::new(IconName::CircleAlert, "Can't read this file", e.to_string())
    };
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    if meta.is_dir() {
        return Err(Notice::new(
            IconName::FolderOpen,
            "This is a folder",
            path.display().to_string(),
        ));
    }
    let fit = preview::FILE.fit(meta.len(), asked);
    if fit != Fit::Load {
        return Err(Notice {
            size: Some(meta.len()),
            ..Notice::too_large(
                "Too large to preview",
                "preview",
                meta.len(),
                preview::FILE,
                fit,
            )
        });
    }
    std::fs::read(path).map_err(unreadable)
}

/// The file as text with its size, or the reason it cannot be previewed;
/// `asked` reads it past its soft size limit.
fn read_text(path: &Path, asked: bool) -> Result<(String, u64), Notice> {
    let unreadable = |e: std::io::Error| {
        Notice::new(IconName::CircleAlert, "Can't read this file", e.to_string())
    };
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    if meta.is_dir() {
        return Err(Notice::new(
            IconName::FolderOpen,
            "This is a folder",
            path.display().to_string(),
        ));
    }
    let fit = preview::FILE.fit(meta.len(), asked);
    if fit != Fit::Load {
        return Err(Notice {
            size: Some(meta.len()),
            ..Notice::too_large(
                "Too large to preview",
                "preview",
                meta.len(),
                preview::FILE,
                fit,
            )
        });
    }
    let bytes = std::fs::read(path).map_err(unreadable)?;
    let size = bytes.len() as u64;
    let binary = || Notice {
        size: Some(size),
        ..Notice::new(
            IconName::File,
            "Binary file",
            "This file isn't text. Open it with its default app instead.",
        )
    };
    if looks_binary(&bytes) {
        return Err(binary());
    }
    String::from_utf8(bytes)
        .map(|t| (t, size))
        .map_err(|_| binary())
}

/// A NUL byte in the first 8 KB, as git decides.
fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

/// Lines in a buffer, as the header counts them: a trailing newline doesn't
/// start another.
fn rope_lines(text: &Rope) -> usize {
    match text.len() {
        0 => 0,
        len => text.lines_len() - usize::from(text.byte(len - 1) == b'\n'),
    }
}

/// Files the pane can render: by extension, as editors and forges do.
fn is_markdown(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["md", "markdown", "mdx", "mdown", "mkd"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// How far down the document an editor scrolled `top_row` rows is, from 0
/// at the top to 1 where its last row shows.
fn scroll_share(top_row: f32, total_rows: usize, visible_rows: usize) -> f32 {
    let range = total_rows.saturating_sub(visible_rows).max(1) as f32;
    (top_row / range).clamp(0., 1.)
}

/// Put the preview back where it was before a re-parse changed its block
/// count, which resets the list to the top.
fn restore_scroll(restore: &Cell<Option<(ListOffset, usize)>>, list: &ListState) {
    let Some((top, count)) = restore.get() else {
        return;
    };
    let now = list.item_count();
    if now == count {
        return;
    }
    restore.set(None);
    if now > 0 {
        list.scroll_to(ListOffset {
            item_ix: top.item_ix.min(now - 1),
            ..top
        });
    }
}

/// Decoded `data:` images by URL, so a frame doesn't decode them again.
pub type EmbeddedImages = Mutex<HashMap<SharedUri, Option<Arc<Image>>>>;

/// Where a preview image loads from: relative paths against the file's
/// directory, `data:` URLs decoded, anything else as the URL it is.
fn image_source(dir: &Path, embedded: &EmbeddedImages, uri: &SharedUri) -> ImageSource {
    let url: &str = uri;
    if url.starts_with("data:") {
        return embedded_image(embedded, uri).unwrap_or_else(|| uri.clone().into());
    }
    match local_target(dir, url) {
        Some(path) => path.into(),
        None => uri.clone().into(),
    }
}

/// The image a `data:` URL carries, decoded the first time it is asked for.
fn embedded_image(embedded: &EmbeddedImages, uri: &SharedUri) -> Option<ImageSource> {
    let mut cache = embedded.lock().unwrap_or_else(PoisonError::into_inner);
    // Typing inside a data URL makes a new one per keystroke.
    if cache.len() >= 32 && !cache.contains_key(uri) {
        cache.clear();
    }
    let image = cache.entry(uri.clone()).or_insert_with(|| data_image(uri));
    image.clone().map(ImageSource::Image)
}

/// An image that loads without the network: a `data:` URL's, or a local
/// file's (an absolute path or a `file:` URL). `None` for anything else,
/// network shares (`//host/share`, `\\host\share`) included.
pub fn offline_image(embedded: &EmbeddedImages, uri: &SharedUri) -> Option<ImageSource> {
    if uri.starts_with("data:") {
        return embedded_image(embedded, uri);
    }
    local_target(Path::new(""), uri)
        .filter(|path| {
            let bytes = path.as_os_str().as_encoded_bytes();
            let share = bytes.len() >= 2 && bytes[..2].iter().all(|b| matches!(b, b'/' | b'\\'));
            path.is_absolute() && !share
        })
        .map(Into::into)
}

/// Above a preview with Mermaid blocks and no renderer: what the blocks
/// are and a way to draw them (a one-time download, not part of the app).
fn diagram_banner(md: &Markdown, cx: &App) -> Option<Div> {
    mermaid::banner(md.diagram_blocks, "install-diagram-renderer", cx)
        .map(|banner| banner.mx_6().mt_3())
}

/// The image a base64 `data:` URL carries, if GPUI can decode its type.
fn data_image(url: &str) -> Option<Arc<Image>> {
    let (meta, data) = url.strip_prefix("data:")?.split_once(',')?;
    let format = ImageFormat::from_mime_type(meta.strip_suffix(";base64")?)?;
    let bytes = BASE64.decode(data.trim()).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// A clicked preview link: URLs in the browser, another Markdown file in
/// this pane (`pane`), other local files (relative to the Markdown file) in
/// their default app, in-page anchors nowhere.
fn open_link(
    dir: &Path,
    url: &str,
    focus: &FocusHandle,
    pane: EntityId,
    window: &mut Window,
    cx: &mut App,
) {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') {
        return;
    }
    match local_target(dir, url) {
        Some(path) if path.is_file() && is_markdown(&path) => {
            window.focus(focus, cx);
            window.dispatch_action(Box::new(ShowInPane { pane, path }), cx);
        }
        Some(path) if path.exists() => cx.open_with_system(&path),
        Some(_) => {}
        None => cx.open_url(url),
    }
}

/// A link or image target as a local path, relative ones against `dir`.
/// `None` for URLs with a scheme other than `file:`, and for bare anchors.
fn local_target(dir: &Path, url: &str) -> Option<PathBuf> {
    let url = url.trim();
    let rest = match url.strip_prefix("file://") {
        Some(rest) => rest,
        None if has_scheme(url) => return None,
        None => url,
    };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let path = percent_decode(&rest[..end]);
    // An absolute path replaces `dir`.
    (!path.is_empty()).then(|| dir.join(path))
}

/// `url` starts with a URL scheme (`https:`, `mailto:`). A single letter is
/// a Windows drive, not a scheme.
fn has_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// `%XX` escapes decoded; text that doesn't decode to UTF-8 stays as is.
fn percent_decode(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// What a file's metadata says about its content: a change in either means
/// someone wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

/// `path`'s stamp, `None` when it is gone or unreadable.
fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some(Stamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// What an outside write to the file means for the buffer.
#[derive(Debug, PartialEq, Eq)]
enum Outside {
    /// The disk still holds the saved text (touched, or rewritten as is).
    Same,
    /// The disk now holds exactly the buffer: it becomes the saved text.
    Adopt,
    /// A clean buffer follows the disk.
    Reload,
    /// Unsaved edits and a different disk text: the user decides.
    Conflict,
}

fn outside_write(disk: &str, saved: &Rope, buffer: &Rope) -> Outside {
    if *buffer == disk {
        Outside::Adopt
    } else if *saved == disk {
        Outside::Same
    } else if buffer == saved {
        Outside::Reload
    } else {
        Outside::Conflict
    }
}

/// Replace the editor's text, keeping its selection and scroll where they
/// were so an outside write doesn't jump the view.
fn replace_buffer(editor: &Entity<EditorState>, text: String, window: &mut Window, cx: &mut App) {
    editor.update(cx, |state, cx| {
        let range = state.selected_range();
        let reversed = state.is_selection_reversed();
        let scroll = state.scroll_offset();
        state.set_value(text, window, cx);
        let len = state.text().len();
        state.set_selected_range_with_direction(
            range.start.min(len)..range.end.min(len),
            reversed,
            cx,
        );
        state.set_scroll_offset(scroll, cx);
    });
}

/// Save `text` to `path` and return the file's new stamp.
fn save_rope(path: &Path, text: &Rope) -> io::Result<Option<Stamp>> {
    atomic_write(path, |out| {
        text.chunks()
            .try_for_each(|chunk| out.write_all(chunk.as_bytes()))
    })?;
    Ok(stamp_of(path))
}

/// Replace the file at `path` with what `write` produces. The bytes go to a
/// sibling temp file that takes the file's permissions and is renamed over
/// it, so a failed write leaves the file as it was. A symlink is followed:
/// the link stays and its target is replaced.
fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let target = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let permissions = match fs::metadata(&target) {
        Ok(meta) if meta.permissions().readonly() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the file is read-only",
            ));
        }
        Ok(meta) => Some(meta.permissions()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
    let temp = target.with_file_name(format!(
        ".{}.{}-{}.saving",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let mut out = BufWriter::new(file);
        write(&mut out)?;
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        fs::rename(&temp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A diff of `size` bytes loads, or the notice that takes its place.
fn patch_fits(size: u64, asked: bool) -> Result<(), Notice> {
    match preview::PATCH.fit(size, asked) {
        Fit::Load => Ok(()),
        fit => Err(Notice::too_large(
            "Diff too large",
            "diff",
            size,
            preview::PATCH,
            fit,
        )),
    }
}

/// What `commit` changed in one file, against `parent` (the empty tree for a
/// root commit); `asked` loads it past the soft size limit.
fn load_commit_patch(
    root: &Path,
    abs: &Path,
    commit: &str,
    parent: Option<&str>,
    asked: bool,
) -> Result<String, Notice> {
    let target = crate::features::backend::there(root, abs);
    let mut args = match parent {
        Some(parent) => vec!["diff", "--no-color", "--no-ext-diff", parent, commit],
        None => vec!["show", "--format=", "--no-color", "--no-ext-diff", commit],
    };
    args.extend(["--", target.as_ref()]);
    let Some(patch) = git(root, &args) else {
        return Err(Notice::new(
            IconName::GitBranch,
            "Commit not found",
            commit.get(..7).unwrap_or(commit).to_string(),
        ));
    };
    patch_fits(patch.len() as u64, asked)?;
    Ok(patch)
}

/// The unified diff for one file: staged and unstaged changes against HEAD,
/// or the whole file as added when it is untracked; `asked` loads it past
/// the soft size limit.
fn load_patch(root: &Path, abs: &Path, rel: &str, asked: bool) -> Result<String, Notice> {
    // The path as git reads it where the repository's agents run.
    let target = crate::features::backend::there(root, abs);
    let diff = |extra: &[&str]| {
        let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
        args.extend_from_slice(extra);
        args.extend(["--", target.as_ref()]);
        git(root, &args)
    };
    // A repository without commits has no HEAD: staged, else unstaged.
    let tracked = diff(&["HEAD"]).or_else(|| {
        diff(&["--cached"])
            .filter(|p| !p.trim().is_empty())
            .or_else(|| diff(&[]))
    });
    let Some(patch) = tracked else {
        return Err(Notice::new(
            IconName::GitBranch,
            "Not a git repository",
            root.display().to_string(),
        ));
    };
    if !patch.trim().is_empty() {
        patch_fits(patch.len() as u64, asked)?;
        return Ok(patch);
    }
    let untracked = git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            target.as_ref(),
        ],
    )
    .is_some_and(|s| s.starts_with("??"));
    if !untracked {
        return Err(Notice::new(
            IconName::CircleCheck,
            "No changes",
            "This file matches HEAD.",
        ));
    }
    // Its patch is the file plus a byte a line: the file's size decides.
    patch_fits(fs::metadata(abs).map_or(0, |m| m.len()), asked)?;
    let (text, _) = read_text(abs, true)?;
    Ok(untracked_patch(rel, &text))
}

/// A git-style patch adding `text` as the new file `path`.
fn untracked_patch(path: &str, text: &str) -> String {
    let mut patch = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n"
    );
    if text.is_empty() {
        return patch;
    }
    let lines: Vec<&str> = text.lines().collect();
    patch.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
    for line in &lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    if !text.ends_with('\n') {
        patch.push_str("\\ No newline at end of file\n");
    }
    patch
}

/// The single file of a one-path patch, or a notice for binary, empty or
/// malformed patches.
fn parse_patch(patch: &str) -> Result<DiffFile, Notice> {
    let files = DiffFile::parse(patch).map_err(|e| {
        Notice::new(
            IconName::CircleAlert,
            "Couldn't read the diff",
            e.to_string(),
        )
    })?;
    let Some(file) = files.into_iter().next() else {
        return Err(Notice::new(
            IconName::CircleCheck,
            "No changes",
            "This file matches HEAD.",
        ));
    };
    if file.is_binary() {
        return Err(Notice::new(
            IconName::File,
            "Binary file changed",
            "Binary changes can't be shown as text.",
        ));
    }
    // `has_changes` also counts mode-only changes and empty added files.
    if file.additions() == 0 && file.deletions() == 0 {
        let detail = match file.status() {
            DiffFileStatus::Added => "A new, empty file.",
            DiffFileStatus::Deleted => "An empty file was deleted.",
            DiffFileStatus::Renamed => "Renamed without content changes.",
            _ => "Only the file mode changed.",
        };
        return Err(Notice::new(
            IconName::CircleCheck,
            "No content changes",
            detail,
        ));
    }
    Ok(file)
}

fn status_label(status: DiffFileStatus) -> &'static str {
    match status {
        DiffFileStatus::Added => "Added",
        DiffFileStatus::Deleted => "Deleted",
        DiffFileStatus::Renamed => "Renamed",
        DiffFileStatus::Copied => "Copied",
        DiffFileStatus::Conflicted => "Conflict",
        _ => "Modified",
    }
}

fn status_tint(label: &str) -> Hsla {
    match label {
        "Added" => ui::success(),
        "Deleted" | "Conflict" => ui::danger(),
        "Renamed" | "Copied" => ui::info(),
        _ => ui::warning(),
    }
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = crate::features::backend::git(cwd, &[])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use gentle_core::image_viewer::{ImageKind, ImageZoom};
    use gpui_kit::{ImageFormat, ImageSource, Resource, SharedUri};

    use super::{
        EmbeddedImages, ImageState, Outside, Rope, SvgMode, atomic_write, data_image,
        gpui_image_format, has_scheme, image_kind, is_markdown, local_target, looks_binary,
        offline_image, outside_write, parse_patch, percent_decode, read_image_bytes, read_text,
        rope_lines, save_rope, scroll_share, status_label, untracked_patch,
    };

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gentle-viewer-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const MODIFIED: &str = "diff --git a/src/lib.rs b/src/lib.rs
index 3b18e51..a1c2d3e 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,5 @@
 fn main() {
-    println!(\"hi\");
+    let name = \"gentle\";
+    println!(\"hi {name}\");
 }
 
";

    #[test]
    fn modified_patch_counts_changes() {
        let file = parse_patch(MODIFIED).expect("parses");
        assert_eq!(file.path().as_ref(), "src/lib.rs");
        assert_eq!((file.additions(), file.deletions()), (2, 1));
        assert_eq!(status_label(file.status()), "Modified");
    }

    #[test]
    fn untracked_file_is_all_added() {
        let patch = untracked_patch("notes/todo.md", "# Todo\n- one\n- two");
        assert!(patch.contains("@@ -0,0 +1,3 @@\n+# Todo\n+- one\n+- two\n\\ No newline"));
        let file = parse_patch(&patch).expect("parses");
        assert_eq!(file.path().as_ref(), "notes/todo.md");
        assert_eq!((file.additions(), file.deletions()), (3, 0));
        assert_eq!(status_label(file.status()), "Added");
    }

    #[test]
    fn empty_and_binary_patches_are_notices() {
        assert!(parse_patch("").is_err());
        assert!(parse_patch(&untracked_patch("empty.txt", "")).is_err());
        let binary = "diff --git a/logo.png b/logo.png
index 1111111..2222222 100644
Binary files a/logo.png and b/logo.png differ
";
        match parse_patch(binary) {
            Err(notice) => assert_eq!(notice.title, "Binary file changed"),
            Ok(_) => panic!("binary patches are notices"),
        }
    }

    #[test]
    fn text_detection() {
        assert!(looks_binary(b"PNG\0\x01"));
        assert!(!looks_binary("héllo".as_bytes()));
    }

    #[test]
    fn buffer_lines_ignore_a_trailing_newline() {
        for (text, lines) in [
            ("", 0),
            ("a", 1),
            ("a\n", 1),
            ("\n", 1),
            ("a\nb\n", 2),
            ("a\n\nb", 3),
            ("x\r\ny", 2),
        ] {
            assert_eq!(rope_lines(&Rope::from(text)), lines, "{text:?}");
        }
    }

    #[test]
    fn large_files_load_once_asked_up_to_the_hard_limit() {
        use gentle_core::preview::FILE;

        let dir = temp_dir("large");
        let big = dir.join("big.txt");
        fs::write(&big, "a\n".repeat(FILE.soft as usize / 2 + 1)).unwrap();
        let notice = read_text(&big, false).unwrap_err();
        assert!(notice.load_anyway, "{notice:?}");
        assert_eq!(notice.size, Some(FILE.soft + 2));
        let (text, size) = read_text(&big, true).unwrap();
        assert_eq!((text.len() as u64, size), (FILE.soft + 2, FILE.soft + 2));

        let huge = dir.join("huge.txt");
        fs::File::create(&huge)
            .unwrap()
            .set_len(FILE.hard + 1)
            .unwrap();
        let notice = read_text(&huge, true).unwrap_err();
        assert!(!notice.load_anyway, "{notice:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_round_trips_bytes() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("notes.md");
        fs::write(&path, "old").unwrap();
        // Large enough to span many rope chunks; CRLF, tabs, no final newline.
        let text = "línea\tuno ✓\r\n".repeat(20_000) + "end";
        save_rope(&path, &Rope::from(text.as_str())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
        assert_eq!(entries(&dir), ["notes.md"]);
        // A file that is gone is written back.
        fs::remove_file(&path).unwrap();
        save_rope(&path, &Rope::from("back")).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "back");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_write_keeps_the_file() {
        let dir = temp_dir("failed");
        let path = dir.join("main.rs");
        fs::write(&path, "fn main() {}\n").unwrap();
        let result = atomic_write(&path, |out| {
            out.write_all(b"fn ma")?;
            Err(io::Error::other("disk full"))
        });
        assert_eq!(result.unwrap_err().to_string(), "disk full");
        assert_eq!(fs::read_to_string(&path).unwrap(), "fn main() {}\n");
        assert_eq!(entries(&dir), ["main.rs"], "the temp file is removed");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_permissions_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = temp_dir("perms");
        let script = dir.join("run.sh");
        fs::write(&script, "echo hi\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o750)).unwrap();
        let link = dir.join("link.sh");
        symlink(&script, &link).unwrap();
        save_rope(&link, &Rope::from("echo bye\n")).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&script).unwrap(), "echo bye\n");
        let mode = fs::metadata(&script).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);

        // Read-only files are refused, not replaced.
        fs::set_permissions(&script, fs::Permissions::from_mode(0o444)).unwrap();
        let err = save_rope(&script, &Rope::from("nope")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&script).unwrap(), "echo bye\n");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn outside_writes_reload_clean_buffers_and_flag_dirty_ones() {
        let saved = Rope::from("v1");
        let clean = saved.clone();
        let edited = Rope::from("v1 + mine");
        assert_eq!(outside_write("v2", &saved, &clean), Outside::Reload);
        assert_eq!(outside_write("v2", &saved, &edited), Outside::Conflict);
        assert_eq!(outside_write("v1", &saved, &edited), Outside::Same);
        assert_eq!(outside_write("v1", &saved, &clean), Outside::Adopt);
        assert_eq!(outside_write("v1 + mine", &saved, &edited), Outside::Adopt);
    }

    #[test]
    fn markdown_files_by_extension() {
        for name in ["README.md", "notes.MARKDOWN", "page.mdx", "a.mdown"] {
            assert!(is_markdown(std::path::Path::new(name)), "{name}");
        }
        for name in ["README", "main.rs", "md"] {
            assert!(!is_markdown(std::path::Path::new(name)), "{name}");
        }
    }

    #[test]
    fn preview_links_resolve_against_the_file() {
        let dir = std::path::Path::new("/repo/docs");
        let local = |url| local_target(dir, url);
        assert_eq!(
            local("img/logo.png"),
            Some(PathBuf::from("/repo/docs/img/logo.png"))
        );
        assert_eq!(
            local("../README.md#install"),
            Some(PathBuf::from("/repo/docs/../README.md"))
        );
        assert_eq!(
            local("my%20notes.md?plain=1"),
            Some(PathBuf::from("/repo/docs/my notes.md"))
        );
        assert_eq!(local("/etc/hosts"), Some(PathBuf::from("/etc/hosts")));
        assert_eq!(
            local("file:///tmp/a.png"),
            Some(PathBuf::from("/tmp/a.png"))
        );
        assert_eq!(
            local("docs/a:b.png"),
            Some(PathBuf::from("/repo/docs/docs/a:b.png"))
        );
        for url in [
            "https://example.com/a.png",
            "mailto:me@x.io",
            "data:image/png;base64,AA==",
            "#top",
            "",
        ] {
            assert_eq!(local(url), None, "{url}");
        }
        assert!(has_scheme("HTTPS://x") && has_scheme("git+ssh://x"));
        assert!(!has_scheme("C:/repo/a.md") && !has_scheme("a.md"));
        assert_eq!(percent_decode("%E2%9C%93 100%"), "✓ 100%");
        assert_eq!(percent_decode("%FF"), "%FF");
    }

    #[test]
    fn offline_images_never_reach_the_network() {
        let embedded = EmbeddedImages::default();
        let image = |url: &'static str| offline_image(&embedded, &SharedUri::from(url));
        assert!(matches!(
            image("data:image/png;base64,iVBORw0KGgo="),
            Some(ImageSource::Image(_))
        ));
        let file = if cfg!(windows) {
            "C:\\a.png"
        } else {
            "file:///tmp/a.png"
        };
        assert!(matches!(
            image(file),
            Some(ImageSource::Resource(Resource::Path(_)))
        ));
        for url in [
            "https://example.com/a.png",
            "//example.com/a.png",
            "file:////host/share/a.png",
            "\\\\host\\share\\a.png",
            "a.png",
            "data:text/plain,hi",
        ] {
            assert!(image(url).is_none(), "{url}");
        }
    }

    #[test]
    fn embedded_images_decode() {
        let png = data_image("data:image/png;base64,iVBORw0KGgo=").expect("decodes");
        assert_eq!(png.bytes(), b"\x89PNG\r\n\x1a\n");
        assert!(data_image("data:text/plain;base64,aGVsbG8=").is_none());
        assert!(data_image("data:image/png;base64,not*base64").is_none());
        assert!(data_image("https://example.com/logo.png").is_none());
    }

    #[test]
    fn split_scroll_share() {
        assert_eq!(scroll_share(0., 100, 40), 0.);
        assert_eq!(scroll_share(30., 100, 40), 0.5);
        assert_eq!(scroll_share(60., 100, 40), 1.);
        // Past the last line, and documents that fit.
        assert_eq!(scroll_share(90., 100, 40), 1.);
        assert_eq!(scroll_share(0., 10, 40), 0.);
    }

    #[test]
    fn image_files_detect_format_and_read_bytes() {
        for (name, kind, fmt) in [
            ("photo.PNG", ImageKind::Png, ImageFormat::Png),
            ("shot.jpg", ImageKind::Jpeg, ImageFormat::Jpeg),
            ("shot.JPEG", ImageKind::Jpeg, ImageFormat::Jpeg),
            ("banner.webp", ImageKind::Webp, ImageFormat::Webp),
            ("app.ico", ImageKind::Ico, ImageFormat::Png),
            ("icon.svg", ImageKind::Svg, ImageFormat::Svg),
        ] {
            let detected = image_kind(Path::new(name)).expect(name);
            assert_eq!(detected, kind);
            assert_eq!(gpui_image_format(detected), fmt);
        }
        assert!(image_kind(Path::new("notes.md")).is_none());

        let dir = std::env::temp_dir().join(format!("gentle-image-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let png_path = dir.join("sample.png");
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&64u32.to_be_bytes());
        png[20..24].copy_from_slice(&32u32.to_be_bytes());
        fs::write(&png_path, &png).unwrap();

        let bytes = read_image_bytes(&png_path, false).expect("reads png");
        let state = ImageState::try_from_bytes(ImageKind::Png, bytes).expect("valid png");
        assert_eq!(state.dims, Some((64, 32)));
        assert_eq!(state.zoom, ImageZoom::Fit);

        let missing = read_image_bytes(&dir.join("missing.png"), false);
        assert!(missing.is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_ico_returns_error_notice_instead_of_png_fallback() {
        let err = match ImageState::try_from_bytes(ImageKind::Ico, b"not-an-ico".to_vec()) {
            Ok(_) => panic!("invalid ico should fail"),
            Err(err) => err,
        };
        assert_eq!(err.title, "Can't preview this image");
    }

    #[test]
    fn oversized_decoded_image_is_rejected() {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&20_000u32.to_be_bytes());
        let err = match ImageState::try_from_bytes(ImageKind::Png, png) {
            Ok(_) => panic!("oversized image should fail"),
            Err(err) => err,
        };
        assert_eq!(err.title, "Image too large to preview");
    }

    #[test]
    fn svg_preview_state_parses_dimensions_and_modes() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 64"></svg>"#;
        let state = ImageState::try_from_bytes(ImageKind::Svg, svg.to_vec()).expect("valid svg");
        assert_eq!(state.dims, Some((128, 64)));
        assert_eq!(SvgMode::Source.index(), 0);
        assert_eq!(SvgMode::Preview.index(), 1);

        let updated_svg =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="128"></svg>"#;
        let next =
            ImageState::try_from_bytes(ImageKind::Svg, updated_svg.to_vec()).expect("updated svg");
        assert_eq!(next.dims, Some((256, 128)));

        let dir_err = match read_image_bytes(&std::env::temp_dir(), false) {
            Ok(_) => panic!("directory should fail"),
            Err(err) => err,
        };
        assert_eq!(dir_err.title, "This is a folder");
    }
}
