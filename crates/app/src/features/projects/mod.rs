//! The Projects sidebar pane: several projects, each linked to a folder,
//! with nested nodes up to four levels, kept in SQLite ([`Store`]). Its rows
//! follow the Files tree's: chevron, indentation, icon, truncated label,
//! hover and selection, and an inline name field for adding and renaming.

pub mod notes_dialog;
mod store;
pub use store::{Status, Store};

use notes_dialog::{NotesDialog, NotesDialogEvent};
use std::collections::HashSet;
use std::path::PathBuf;

use gentle_core::projects::{self, Project};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The Files tree's row frame: same height and indentation, so both trees
/// line up in the sidebar.
const ROW_HEIGHT: f32 = 26.;
const INDENT: f32 = 14.;
/// The tree's key context; the bindings below add `&& !Input` to it.
const CONTEXT: &str = "Projects";
const KEY_CONTEXT: &str = "Projects && !Input";

actions!(
    projects,
    [
        Toggle,
        SelectPrev,
        SelectNext,
        NewChild,
        Rename,
        ChooseFolder,
        OpenFolder,
        Delete
    ]
);

/// The pane's shortcuts, live while its tree has focus.
pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("enter", Toggle, ctx),
        KeyBinding::new("space", Toggle, ctx),
        KeyBinding::new("up", SelectPrev, ctx),
        KeyBinding::new("down", SelectNext, ctx),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectsEvent {
    /// Open a project's folder in the workspace ("Open folder").
    OpenFolder(PathBuf),
    /// Show this image of a note (PNG bytes) in the workspace's image pane.
    OpenImage(Vec<u8>),
}

/// A node row being dragged, to land on another row of its project.
#[derive(Clone, PartialEq, Eq)]
struct NodeDrag {
    id: i64,
    name: String,
}

/// Where on the row under the pointer a dragged node would land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPlace {
    /// Above the row: before it, under its parent.
    Before,
    /// On the row: its last child.
    Into,
    /// Below the row: after it, under its parent.
    After,
}

/// Why a dragged node can't land where it was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    OtherProject,
    OwnSubtree,
    TooDeep,
}

impl Refusal {
    fn key(self) -> &'static str {
        match self {
            Self::OtherProject => "projects.move.other_project",
            Self::OwnSubtree => "projects.move.own_subtree",
            Self::TooDeep => "projects.move.too_deep",
        }
    }
}

/// Where a node sits in the tree.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Place {
    project: i64,
    /// The node it is a child of; a project's own row and a root have none.
    parent: Option<i64>,
    depth: usize,
    index: usize,
    children: usize,
    /// How many levels lie below it (0 for a leaf).
    height: usize,
}

/// `id`'s place in the tree, or `None` when it isn't in it.
fn located(tree: &[Project], id: i64) -> Option<Place> {
    for (index, project) in tree.iter().enumerate() {
        if project.id == id {
            return Some(Place {
                project: id,
                parent: None,
                depth: 0,
                index,
                children: project.children.len(),
                height: below(&project.children),
            });
        }
        if let Some(place) = placed(&project.children, project.id, None, 1, id) {
            return Some(place);
        }
    }
    None
}

fn placed(
    nodes: &[projects::Node],
    project: i64,
    parent: Option<i64>,
    depth: usize,
    id: i64,
) -> Option<Place> {
    for (index, node) in nodes.iter().enumerate() {
        if node.id == id {
            return Some(Place {
                project,
                parent,
                depth,
                index,
                children: node.children.len(),
                height: below(&node.children),
            });
        }
        if let Some(place) = placed(&node.children, project, Some(node.id), depth + 1, id) {
            return Some(place);
        }
    }
    None
}

fn below(nodes: &[projects::Node]) -> usize {
    nodes
        .iter()
        .map(|node| 1 + below(&node.children))
        .max()
        .unwrap_or(0)
}

/// What follows the pointer while a node is dragged: the app's drag chip.
struct DragGhost(SharedString);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(ui::raised())
            .border_1()
            .border_color(ui::petal().opacity(0.5))
            .shadow_lg()
            .text_xs()
            .text_color(ui::fg())
            .child(
                Icon::new(IconName::GripHorizontal)
                    .xsmall()
                    .text_color(ui::petal()),
            )
            .child(self.0.clone())
    }
}

/// The drop hint of a row: a line where a sibling would go, nothing for a
/// row that takes the node as its child (that row is highlighted instead).
fn drop_marker(place: Option<DropPlace>) -> Option<Div> {
    let edge = match place? {
        DropPlace::Before => div().top_0(),
        DropPlace::After => div().bottom_0(),
        DropPlace::Into => return None,
    };
    Some(
        edge.absolute()
            .left_0()
            .right_0()
            .h(px(2.))
            .rounded_full()
            .bg(ui::accent()),
    )
}

/// What the inline name field edits: a node's name, or a new node under
/// `parent` (`None`: a new project).
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditTarget {
    Rename(i64),
    New { parent: Option<i64> },
}

/// An inline name field: renaming a row or naming a new node.
struct Editing {
    target: EditTarget,
    input: Entity<InputState>,
    _subscription: Subscription,
}

#[derive(Clone)]
enum Item {
    Node(projects::Row),
    /// The name field of a node being created.
    Draft {
        is_project: bool,
    },
}

#[derive(Clone)]
struct Row {
    item: Item,
    depth: usize,
    /// The node's status; `None` when none is set (or it is the draft).
    status: Option<Status>,
    /// Whether a note worth marking is saved on the node.
    has_note: bool,
}

impl Row {
    fn id(&self) -> Option<i64> {
        match &self.item {
            Item::Node(node) => Some(node.id),
            Item::Draft { .. } => None,
        }
    }
}

/// The Notes dialog open over the pane.
struct Notes {
    view: Entity<NotesDialog>,
    _subscription: Subscription,
}

pub struct ProjectsView {
    /// `None` without a data directory or when the database couldn't open:
    /// the pane then says it is unavailable.
    store: Option<Store>,
    /// The whole tree, read again from the store after every change.
    tree: Vec<Project>,
    expanded: HashSet<i64>,
    /// The row actions apply to.
    selected: Option<i64>,
    /// The visible tree, flattened; rebuilt when the tree or expansion change.
    rows: Vec<Row>,
    editing: Option<Editing>,
    notes: Option<Notes>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// While a node is dragged: it, the row under the pointer and where on
    /// it; every row draws its hint from this.
    drag_over: Option<(i64, i64, DropPlace)>,
}

impl EventEmitter<ProjectsEvent> for ProjectsView {}

impl ProjectsView {
    /// The pane over the app's data directory ([`crate::shared::data_dir::app`]).
    pub fn new(data_dir: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let store = Store::app(data_dir).ok().flatten();
        Self::with_store(store, cx)
    }

    /// The pane over a store already open (`None`: the unavailable pane).
    pub fn with_store(store: Option<Store>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            store,
            tree: Vec::new(),
            expanded: HashSet::new(),
            selected: None,
            rows: Vec::new(),
            editing: None,
            notes: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            drag_over: None,
        };
        this.reload(cx);
        this
    }

    /// Read the tree from the store again and drop what no longer exists.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.tree = self
            .store
            .as_ref()
            .and_then(|store| store.tree().ok())
            .unwrap_or_default();
        let tree = &self.tree;
        self.expanded
            .retain(|id| projects::depth_of(tree, *id).is_some());
        if self
            .selected
            .is_some_and(|id| projects::depth_of(tree, id).is_none())
        {
            self.selected = None;
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Flatten the tree: visible nodes in order, and the draft row right
    /// under the node it is added to (first, for a new project).
    fn rebuild_rows(&mut self) {
        let new = self.editing.as_ref().and_then(|e| match e.target {
            EditTarget::New { parent } => Some(parent),
            _ => None,
        });
        let draft = |depth, is_project| Row {
            item: Item::Draft { is_project },
            depth,
            status: None,
            has_note: false,
        };
        let mut rows = Vec::new();
        if new == Some(None) {
            rows.push(draft(0, true));
        }
        // The draft lands after the parent's subtree: where the store appends it.
        let mut pending: Option<usize> = None;
        for node in projects::rows(&self.tree, &self.expanded) {
            let (id, depth) = (node.id, node.depth);
            if pending.is_some_and(|at| depth < at) {
                rows.push(draft(pending.take().unwrap_or(0), false));
            }
            rows.push(Row {
                item: Item::Node(node),
                depth,
                status: None,
                has_note: false,
            });
            if new == Some(Some(id)) {
                pending = Some(depth + 1);
            }
        }
        if let Some(at) = pending {
            rows.push(draft(at, false));
        }
        // Each node's status and whether it has a note, read with the tree.
        if let Some(store) = self.store.as_ref() {
            for row in &mut rows {
                let Some(id) = row.id() else {
                    continue;
                };
                row.status = store.status(id).ok().flatten();
                row.has_note = store.has_note(id).unwrap_or(false);
            }
        }
        self.rows = rows;
    }

    /// The visible row of `id`.
    fn row_of(&self, id: i64) -> Option<&projects::Row> {
        self.rows.iter().find_map(|row| match &row.item {
            Item::Node(node) if node.id == id => Some(node),
            _ => None,
        })
    }

    fn row_index(&self, id: i64) -> Option<usize> {
        self.rows.iter().position(|row| row.id() == Some(id))
    }

    /// Expand or fold the node; a node without children stays as it is.
    pub fn toggle(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(node) = self.row_of(id) else {
            return;
        };
        if !node.has_children {
            return;
        }
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// The inline name field for a new node under `parent`, or for a new
    /// project (`None`). Nothing happens without a store, or under a node at
    /// the depth limit: no field, no write.
    pub fn start_new(&mut self, parent: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        if let Some(parent) = parent {
            let depth = projects::depth_of(&self.tree, parent);
            if !depth.is_some_and(projects::can_add) {
                return;
            }
            // The new row shows under its parent.
            self.expanded.insert(parent);
        }
        let placeholder = language::text(cx, "projects.name_placeholder");
        self.begin_edit(EditTarget::New { parent }, "", &placeholder, window, cx);
        let draft = self
            .rows
            .iter()
            .position(|row| matches!(row.item, Item::Draft { .. }));
        if let Some(ix) = draft {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    /// The inline name field over the row of `id`, holding its name.
    pub fn start_rename(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        let Some(node) = self.row_of(id) else {
            return;
        };
        let placeholder = language::text(cx, "projects.name_placeholder");
        let name = node.name.clone();
        self.begin_edit(EditTarget::Rename(id), &name, &placeholder, window, cx);
        if let Some(ix) = self.row_index(id) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    fn begin_edit(
        &mut self,
        target: EditTarget,
        value: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_edit(false, window, cx);
        let value = value.to_string();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value)
                .placeholder(placeholder)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                // Enter commits, and so does clicking away (like editors do).
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_edit(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.editing = Some(Editing {
            target,
            input,
            _subscription: subscription,
        });
        self.rebuild_rows();
        cx.notify();
    }

    fn cancel_edit(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_edit(false, window, cx);
    }

    /// Close the name field. With `commit`, the typed name goes to the store
    /// through the public contract; a blank name, a refused depth or a failed
    /// write closes the field and changes nothing else.
    pub fn finish_edit(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        // Enter and Escape hand the keyboard back to the tree; a click
        // elsewhere keeps its new focus.
        if editing.input.focus_handle(cx).is_focused(window) {
            self.focus.focus(window, cx);
        }
        let typed = editing.input.read(cx).value().to_string();
        self.rebuild_rows();
        cx.notify();
        if !commit {
            return;
        }
        let Some(name) = projects::valid_name(&typed) else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let written = match editing.target {
            EditTarget::Rename(id) => store.rename(id, name).map(|()| id),
            EditTarget::New { parent } => match parent {
                Some(parent) => store.add_node(parent, name),
                None => store.add_project(name, None),
            },
        };
        if let Ok(id) = written {
            self.selected = Some(id);
        }
        self.reload(cx);
    }

    /// Delete the node with its subtree (a project with all of it).
    pub fn delete(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if store.delete(id).is_err() {
            return;
        }
        self.expanded.remove(&id);
        if self.selected == Some(id) {
            self.selected = None;
        }
        self.reload(cx);
    }

    /// Link `folder` to the project `id`: what "Choose folder" writes. Any
    /// other row, or a failed write, changes nothing.
    pub fn set_folder(&mut self, id: i64, folder: PathBuf, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if !self.tree.iter().any(|project| project.id == id) {
            return;
        }
        // Kept as picked, spelled like the workspaces' roots.
        if store
            .set_folder(id, Some(&folder.to_string_lossy()))
            .is_err()
        {
            return;
        }
        self.reload(cx);
    }

    /// Set the status of the node `id` (a status dot's click); a failed
    /// write changes nothing.
    pub fn set_status(&mut self, id: i64, status: Status, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if store.set_status(id, status).is_err() {
            return;
        }
        self.reload(cx);
    }

    /// Where the node `dragged` lands when dropped at `place` on the row
    /// `target`: its new parent (`None`: a root of its project) and its
    /// index among the new parent's children once moved. `Ok(None)` when
    /// nothing would change (itself, or beside a project); a `Refusal` for
    /// another project, its own subtree, and a place past the last level.
    fn move_target(
        &self,
        dragged: i64,
        target: i64,
        place: DropPlace,
    ) -> Result<Option<(Option<i64>, usize)>, Refusal> {
        if dragged == target {
            return Ok(None);
        }
        let (Some(from), Some(on)) = (located(&self.tree, dragged), located(&self.tree, target))
        else {
            return Ok(None);
        };
        // Dropping beside a project would make the node a project's sibling.
        if on.depth == 0 && place != DropPlace::Into {
            return Ok(None);
        }
        if from.project != on.project {
            return Err(Refusal::OtherProject);
        }
        // The target's own parent is the dragged node or below it.
        let mut above = on.parent;
        while let Some(ancestor) = above {
            if ancestor == dragged {
                return Err(Refusal::OwnSubtree);
            }
            above = located(&self.tree, ancestor).and_then(|place| place.parent);
        }
        Ok(Some(match place {
            DropPlace::Into => {
                if !projects::can_add(on.depth) || on.depth + 1 + from.height > projects::MAX_DEPTH
                {
                    return Err(Refusal::TooDeep);
                }
                ((on.depth > 0).then_some(target), on.children)
            }
            DropPlace::Before | DropPlace::After => {
                // The index counts the dragged node as already removed.
                let mut index = on.index + usize::from(place == DropPlace::After);
                if from.parent == on.parent && from.index < on.index {
                    index -= 1;
                }
                (on.parent, index)
            }
        }))
    }

    /// The hint a row shows while a node is dragged over it: where the node
    /// would land, when it can land there.
    fn drop_hint(&self, target: i64) -> Option<DropPlace> {
        let (dragged, row, place) = self.drag_over?;
        if row != target {
            return None;
        }
        matches!(self.move_target(dragged, target, place), Ok(Some(_))).then_some(place)
    }

    /// Drop the dragged node `dragged` on the row `target` at `place`;
    /// the mouse handlers hand this over. The move goes through the store,
    /// the node stays visible under its new parent and is the one selected.
    /// A refused drop says why and changes nothing.
    pub fn drop_node(
        &mut self,
        dragged: i64,
        target: i64,
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drag_over = None;
        let moved = match self.move_target(dragged, target, place) {
            Ok(None) => return,
            Ok(Some(moved)) => moved,
            Err(refusal) => {
                window
                    .push_notification(Notification::error(language::text(cx, refusal.key())), cx);
                cx.notify();
                return;
            }
        };
        let (parent, position) = moved;
        let already_there = located(&self.tree, dragged)
            .is_some_and(|from| from.parent == parent && from.index == position);
        if !already_there {
            let written = self
                .store
                .as_ref()
                .map(|store| store.move_node(dragged, parent, position));
            if let Some(Err(error)) = written {
                let reason =
                    language::text(cx, "projects.move.failed").replace("{}", &error.to_string());
                window.push_notification(Notification::error(reason), cx);
                cx.notify();
                return;
            }
        }
        // The new parent, its project and every node above it show the moved
        // node (read from the tree as it was: nothing above it moved).
        if let Some(project) = located(&self.tree, dragged).map(|from| from.project) {
            self.expanded.insert(project);
            let mut above = parent;
            while let Some(ancestor) = above {
                self.expanded.insert(ancestor);
                above = located(&self.tree, ancestor).and_then(|place| place.parent);
            }
        }
        self.selected = Some(dragged);
        self.reload(cx);
        if let Some(ix) = self.row_index(dragged) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    /// While a node is dragged over this row: remember it and where on it,
    /// from which the row draws its hint.
    fn track_drag(&mut self, id: i64, event: &DragMoveEvent<NodeDrag>, cx: &mut Context<Self>) {
        let bounds = event.bounds;
        let y = event.event.position.y;
        if y < bounds.top() || y >= bounds.bottom() {
            return;
        }
        let along = f32::from(y - bounds.top()) / f32::from(bounds.size.height);
        let place = if along < 0.25 {
            DropPlace::Before
        } else if along >= 0.75 {
            DropPlace::After
        } else {
            DropPlace::Into
        };
        let over = Some((event.drag(cx).id, id, place));
        if self.drag_over != over {
            self.drag_over = over;
            cx.notify();
        }
    }

    /// The tree runs this before its rows on every move of a drag: what was
    /// remembered is dropped, and the row under the pointer remembers again.
    fn leave_drag(
        &mut self,
        event: &DragMoveEvent<NodeDrag>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dragged = event.drag(cx).id;
        if self.drag_over.is_some_and(|over| over.0 == dragged) && self.drag_over.take().is_some() {
            cx.notify();
        }
    }

    /// The drag is over, dropped or not: no hint remains.
    fn end_drag(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag_over.take().is_some() {
            cx.notify();
        }
    }

    /// The Notes dialog of the visible node `id`, over the pane, showing its
    /// saved note; it replaces one already open.
    pub fn open_notes(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.row_of(id) else {
            return;
        };
        let title = node.name.clone();
        let Some((text, images, files)) = self.store.as_ref().and_then(|store| {
            let note = store.note(id).ok()?;
            Some((
                note.text,
                note.images.into_iter().map(|image| image.data).collect(),
                note.files
                    .into_iter()
                    .map(|file| (file.name, file.data))
                    .collect(),
            ))
        }) else {
            return;
        };
        self.close_notes(cx);
        let view = cx.new(|cx| NotesDialog::new(title, text, images, files, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &NotesDialogEvent, window, cx| match event {
                NotesDialogEvent::Save {
                    text,
                    images,
                    files,
                } => this.save_notes(id, text.clone(), images.clone(), files.clone(), window, cx),
                NotesDialogEvent::Cancel => this.close_notes(cx),
                NotesDialogEvent::OpenImage(bytes) => {
                    cx.emit(ProjectsEvent::OpenImage(bytes.clone()))
                }
            },
        );
        self.notes = Some(Notes {
            view,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Save what the dialog hands over as the note of `id`, then close it. A
    /// failed save says why and keeps the dialog open.
    fn save_notes(
        &mut self,
        id: i64,
        text: String,
        images: Vec<Vec<u8>>,
        files: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if let Err(error) = store.save_note(id, &text, &images, &files) {
            let reason =
                language::text(cx, "projects.notes.save_failed").replace("{}", &error.to_string());
            window.push_notification(Notification::error(reason), cx);
            return;
        }
        self.close_notes(cx);
        self.reload(cx);
    }

    /// Close the Notes dialog, keeping nothing of what was typed.
    fn close_notes(&mut self, cx: &mut Context<Self>) {
        if self.notes.take().is_some() {
            cx.notify();
        }
    }

    /// The folder picker for the selected project, as the Files header's
    /// picks its root; cancelling writes nothing.
    fn choose_folder(&mut self, _: &ChooseFolder, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        if self.store.is_none() || !self.tree.iter().any(|project| project.id == id) {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(language::text(cx, "workspace.open_folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.pop() else {
                return;
            };
            let _ = this.update_in(cx, |this, _, cx| this.set_folder(id, path, cx));
        })
        .detach();
    }

    /// Ask the owner to open the folder of the project `id`.
    pub fn open_folder(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(folder) = self
            .tree
            .iter()
            .find(|project| project.id == id)
            .and_then(|project| project.folder.as_deref())
        else {
            return;
        };
        cx.emit(ProjectsEvent::OpenFolder(PathBuf::from(folder)));
    }

    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(id) = self.rows.get(ix).and_then(Row::id) else {
            return;
        };
        self.selected = Some(id);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// A click on a row selects it; a double click renames it.
    fn click_row(&mut self, id: i64, clicks: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.focus.focus(window, cx);
        if clicks == 2 {
            self.start_rename(id, window, cx);
        }
        cx.notify();
    }

    fn toggle_selected(&mut self, _: &Toggle, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected {
            self.focus.focus(window, cx);
            self.toggle(id, cx);
        }
    }

    fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.selected.and_then(|id| self.row_index(id));
        let selectable = self.selectable_rows();
        if let Some(ix) = gentle_core::list_nav::prev(current, &selectable) {
            self.select_row(ix, cx);
        }
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.selected.and_then(|id| self.row_index(id));
        let selectable = self.selectable_rows();
        if let Some(ix) = gentle_core::list_nav::next(current, &selectable) {
            self.select_row(ix, cx);
        }
    }

    /// Nodes can be stepped to; the draft row is skipped.
    fn selectable_rows(&self) -> Vec<bool> {
        self.rows.iter().map(|row| row.id().is_some()).collect()
    }

    fn new_child(&mut self, _: &NewChild, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.selected;
        self.start_new(parent, window, cx);
    }

    fn rename(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected;
        if let Some(id) = id {
            self.start_rename(id, window, cx);
        }
    }

    fn open_folder_action(&mut self, _: &OpenFolder, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected;
        if let Some(id) = id {
            self.open_folder(id, cx);
        }
    }

    fn delete_selected(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected;
        if let Some(id) = id {
            self.delete(id, cx);
        }
    }

    /// The right-click menu for the row `id`: add a child (under the depth
    /// limit), rename, a project's folder (choose it, or open it once set),
    /// delete. Items dispatch the pane's actions.
    fn row_menu(&self, id: i64, menu: PopupMenu, cx: &App, rem_size: Pixels) -> PopupMenu {
        let item = |key: &'static str, icon: IconName, action: Box<dyn Action>| {
            PopupMenuItem::new(language::text(cx, key))
                .icon(Icon::new(icon))
                .action(action)
        };
        let menu = menu
            .action_context(self.focus.clone())
            .min_w(rems(250. / 16.).to_pixels(rem_size));
        let Some(node) = self.row_of(id) else {
            return menu;
        };
        let menu = if projects::can_add(node.depth) {
            menu.item(item(
                "projects.menu_new_child",
                IconName::FolderPlus,
                Box::new(NewChild),
            ))
        } else {
            menu
        };
        let menu = menu.item(item(
            "projects.menu_rename",
            IconName::Pencil,
            Box::new(Rename),
        ));
        let menu = if node.is_project {
            menu.item(item(
                "projects.menu_choose_folder",
                IconName::FolderPlus,
                Box::new(ChooseFolder),
            ))
        } else {
            menu
        };
        let menu = if node.is_project && node.folder.is_some() {
            menu.item(item(
                "projects.menu_open_folder",
                IconName::FolderOpen,
                Box::new(OpenFolder),
            ))
        } else {
            menu
        };
        menu.item(item(
            "projects.menu_delete",
            IconName::Trash,
            Box::new(Delete),
        ))
    }

    fn header_button(id: &'static str, icon: IconName, tooltip: String) -> ActionButton {
        ActionButton::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(icon))
            .tooltip(tooltip)
    }

    // ── Rendering ─────────────────────────────────────────────────────────

    fn render_row(&self, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let node = match &row.item {
            Item::Draft { is_project } => {
                let icon = if *is_project {
                    IconName::Folder
                } else {
                    IconName::File
                };
                return row_shell("projects-draft".into(), row.depth, true)
                    .child(div().w(rems(14. / 16.)))
                    .child(Icon::new(icon).small().text_color(ui::muted()))
                    .children(self.render_name_field(cx));
            }
            Item::Node(node) => node,
        };
        let id = node.id;
        let selected = self.selected == Some(id);
        let open = node.has_children && self.expanded.contains(&id);
        let renaming = matches!(
            self.editing.as_ref().map(|e| e.target),
            Some(EditTarget::Rename(target)) if target == id
        );
        let icon = if node.is_project {
            IconName::Folder
        } else {
            IconName::File
        };
        let element_id = SharedString::from(format!("projects-row-{id}"));
        let hint = self.drop_hint(id);
        let shell = row_shell(
            element_id,
            row.depth,
            selected || renaming || hint == Some(DropPlace::Into),
        )
        .debug_selector({
            let name = node.name.clone();
            move || format!("projects-row-{name}")
        })
        .role(Role::TreeItem)
        .aria_label(node.name.clone())
        .aria_level(row.depth + 1)
        .aria_selected(selected)
        .when(selected, |d| d.aria_active_descendant())
        .when(node.has_children, |d| d.aria_expanded(open))
        .child(
            div()
                .id(SharedString::from(format!("projects-chevron-{id}")))
                .w(rems(14. / 16.))
                .flex()
                .justify_center()
                .cursor_pointer()
                .when(node.has_children, |d| {
                    d.child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(ui::faint()),
                    )
                })
                // The chevron folds and expands; the click doesn't
                // reach the row, which only selects.
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle(id, cx);
                })),
        )
        .child(Icon::new(icon).small().text_color(ui::muted()));
        if renaming {
            return shell.children(self.render_name_field(cx));
        }
        let menu_id = id;
        shell
            .child(self.render_status(id, row.status, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(13. / 16.))
                    .text_color(ui::fg())
                    .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(node.name.clone()),
            )
            .cursor_pointer()
            // Bubbles before the context menu opens, so it acts on this row.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.selected = Some(menu_id);
                    this.focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click_row(id, event.click_count(), window, cx)
            }))
            .child(self.render_notes(id, row.has_note, cx))
            .children(drop_marker(hint))
            // Projects stay put; a node follows the pointer as a drag chip.
            .when(!node.is_project, |d| {
                d.on_drag(
                    NodeDrag {
                        id,
                        name: node.name.clone(),
                    },
                    |drag, _, _, cx| cx.new(|_| DragGhost(drag.name.clone().into())),
                )
            })
            // Every move of a drag reaches every row; the one under the
            // pointer keeps it.
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<NodeDrag>, _, cx| {
                    this.track_drag(id, event, cx)
                }),
            )
            .on_drop(cx.listener(move |this, drag: &NodeDrag, window, cx| {
                let place = this
                    .drag_over
                    .filter(|(_, row, _)| *row == id)
                    .map_or(DropPlace::Into, |(_, _, place)| place);
                this.drop_node(drag.id, id, place, window, cx);
            }))
    }

    /// The four status dots of the node `id`: a radio group, the set one
    /// filled; a click sets that status.
    fn render_status(&self, id: i64, status: Option<Status>, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .id(SharedString::from(format!("projects-status-group-{id}")))
            .role(Role::RadioGroup)
            .flex_none()
            .gap(px(3.))
            .children(Status::all().map(|candidate| {
                let set = status == Some(candidate);
                let name = status_key(candidate);
                div()
                    .id(SharedString::from(format!(
                        "projects-status-{id}-{}",
                        candidate.as_str()
                    )))
                    .debug_selector(move || format!("projects-status-{id}-{}", candidate.as_str()))
                    .role(Role::RadioButton)
                    .aria_toggled(if set { Toggled::True } else { Toggled::False })
                    .size(rems(11. / 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(move |window, cx| status_tooltip(name, window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_status(id, candidate, cx)))
                    .child(
                        div()
                            .size(rems(7. / 16.))
                            .rounded_full()
                            .border_1()
                            .border_color(if set { ui::accent() } else { ui::muted() })
                            .when(set, |dot| dot.bg(ui::accent())),
                    )
            }))
            .into_any_element()
    }

    /// The row's Notes chip, marked (accented) when the node has a note; it
    /// opens the note's dialog.
    fn render_notes(&self, id: i64, has_note: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = if has_note {
            "projects.notes.has_note"
        } else {
            "projects.notes.open"
        };
        div()
            .id(SharedString::from(format!("projects-notes-chip-{id}")))
            .debug_selector(move || format!("projects-notes-chip-{id}"))
            .flex_none()
            .cursor_pointer()
            .tooltip(move |window, cx| ui::tooltip(language::text(cx, key)).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.open_notes(id, window, cx)))
            .child(ui::chip(
                language::text(cx, "projects.notes.open"),
                if has_note { ui::accent() } else { ui::muted() },
            ))
            .into_any_element()
    }

    /// The inline name field of the edit in progress.
    fn render_name_field(&self, cx: &mut Context<Self>) -> Option<Div> {
        let editing = self.editing.as_ref()?;
        Some(
            div()
                .flex_1()
                .min_w_0()
                .h(rems(20. / 16.))
                .px_1()
                .flex()
                .items_center()
                .rounded(rems(5. / 16.))
                .bg(ui::well())
                .text_size(rems(13. / 16.))
                .on_action(cx.listener(Self::cancel_edit))
                .child(Input::new(&editing.input).appearance(false).xsmall()),
        )
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let body = if self.rows.is_empty() {
            empty_state(IconName::FolderOpen, language::text(cx, "projects.empty"))
                .into_any_element()
        } else {
            uniform_list(
                "projects-rows",
                self.rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let rows = this.rows[range].to_vec();
                    let view = cx.entity().downgrade();
                    rows.iter()
                        .map(|row| {
                            let id = row.id();
                            let menu_view = view.clone();
                            this.render_row(row, cx).test_support().context_menu(
                                move |menu, window, cx| match (menu_view.upgrade(), id) {
                                    (Some(view), Some(id)) => {
                                        view.read(cx).row_menu(id, menu, cx, window.rem_size())
                                    }
                                    _ => menu,
                                },
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .p_1p5()
            .track_scroll(&self.scroll)
            .into_any_element()
        };
        div()
            .id("projects-tree")
            .role(Role::Tree)
            .aria_label(language::text(cx, "projects.title"))
            .track_focus(&self.focus)
            // Not while a name field is open: its keys are its own.
            .when(self.editing.is_none(), |d| d.key_context(CONTEXT))
            .on_action(cx.listener(Self::toggle_selected))
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::new_child))
            .on_action(cx.listener(Self::rename))
            .on_action(cx.listener(Self::choose_folder))
            .on_action(cx.listener(Self::open_folder_action))
            .on_action(cx.listener(Self::delete_selected))
            .relative()
            .flex_1()
            .min_h_0()
            // A right click off the rows selects nothing.
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if event.button == MouseButton::Right {
                    this.selected = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.focus.focus(window, cx)),
            )
            .on_drag_move(cx.listener(Self::leave_drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .child(body)
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }
}

impl Render for ProjectsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.store.is_none() {
            return v_flex()
                .debug_selector(|| "projects-unavailable".into())
                .size_full()
                .min_h_0()
                .p_4()
                .gap_2()
                .text_xs()
                .text_color(ui::muted())
                .child(Icon::new(IconName::Folder).small())
                .child(language::text(cx, "projects.unavailable"))
                .into_any_element();
        }
        let title = language::text(cx, "projects.title");
        let header = h_flex()
            .h(rems(40. / 16.))
            .pl_3()
            .pr_1p5()
            .gap_0p5()
            .flex_none()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(13.5 / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(title),
            )
            .child(
                Self::header_button(
                    "projects-new-project",
                    IconName::FolderPlus,
                    language::text(cx, "projects.new_project"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.start_new(None, window, cx))),
            );
        v_flex()
            .size_full()
            .min_h_0()
            .relative()
            .child(header)
            .child(self.render_tree(cx))
            // Over the pane: the Notes dialog of the row it was opened from.
            .children(self.notes.as_ref().map(|notes| notes.view.clone()))
            .into_any_element()
    }
}

/// The tooltip of a status dot: its status's name, as the Files tree's
/// header buttons show theirs.
fn status_tooltip(key: &'static str, window: &mut Window, cx: &mut App) -> AnyView {
    #[cfg(test)]
    TOOLTIPS_BUILT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    ui::tooltip(language::text(cx, key)).build(window, cx)
}

/// How many status tooltips the tree was asked to build (tests: one per
/// dot the pointer rests on).
#[cfg(test)]
static TOOLTIPS_BUILT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The tooltip key of each status dot.
fn status_key(status: Status) -> &'static str {
    match status {
        Status::NotStarted => "projects.status.not_started",
        Status::InProgress => "projects.status.in_progress",
        Status::Finished => "projects.status.finished",
        Status::Cancelled => "projects.status.cancelled",
    }
}

/// The frame every tree row shares: the Files tree's height, indent, hover
/// and selection.
fn row_shell(id: SharedString, depth: usize, highlighted: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(rems(ROW_HEIGHT / 16.))
        .w_full()
        .relative()
        .pl(rems((6. + depth as f32 * INDENT) / 16.))
        .pr_2()
        .gap_1p5()
        .rounded_md()
        .border_1()
        .when(highlighted, |d| {
            d.bg(ui::accent().opacity(0.14))
                .border_color(ui::accent().opacity(0.45))
        })
        .when(!highlighted, |d| {
            d.border_color(gpui_kit::transparent_black())
                .hover(|s| s.bg(ui::surface_hover()))
        })
}

fn empty_state(icon: IconName, text: String) -> Div {
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(Icon::new(icon).text_color(ui::faint()))
        .child(
            div()
                .text_size(rems(12. / 16.))
                .text_color(ui::muted())
                .child(text),
        )
}

#[cfg(test)]
mod tests {
    use super::{DropPlace, Item, ProjectsEvent, ProjectsView, Status, Store, TOOLTIPS_BUILT};
    use gpui_kit::AppContext as _;
    use gpui_kit::{
        ClipboardItem, Entity, Image, ImageFormat, Modifiers, MouseButton, Point, TestAppContext,
        VisualTestContext, point, px,
    };
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    /// A store with `Alpha` (folder `/tmp/alpha`), whose node `Backend` holds
    /// `API`, and `Beta` without a folder: (project, node, node, project) ids.
    fn seeded() -> (Store, [i64; 4]) {
        let store = Store::in_memory().unwrap();
        let alpha = store.add_project("Alpha", Some("/tmp/alpha")).unwrap();
        let backend = store.add_node(alpha, "Backend").unwrap();
        let api = store.add_node(backend, "API").unwrap();
        let beta = store.add_project("Beta", None).unwrap();
        (store, [alpha, backend, api, beta])
    }

    fn host(
        cx: &mut TestAppContext,
        store: Option<Store>,
    ) -> (Entity<ProjectsView>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.add_window_view(|_, cx| ProjectsView::with_store(store, cx))
    }

    /// The names of the rows drawn, the draft field included, after a draw.
    fn rows(view: &Entity<ProjectsView>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            view.rows
                .iter()
                .map(|row| match &row.item {
                    Item::Node(node) => node.name.clone(),
                    Item::Draft { .. } => "<draft>".to_string(),
                })
                .collect()
        })
    }

    fn depths(view: &Entity<ProjectsView>, cx: &mut VisualTestContext) -> Vec<usize> {
        view.read_with(cx, |view, _| {
            view.rows.iter().map(|row| row.depth).collect()
        })
    }

    fn bounds(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        cx.run_until_parked();
        cx.debug_bounds(selector)
    }

    /// Type `text` into the open name field and press Enter.
    fn commit(view: &Entity<ProjectsView>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let input = view
                    .editing
                    .as_ref()
                    .expect("a name field is open")
                    .input
                    .clone();
                input.update(cx, |state, cx| state.set_value(text, window, cx));
                view.finish_edit(true, window, cx);
            })
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn rows_list_projects_and_children_in_depth_order(cx: &mut TestAppContext) {
        let (store, [alpha, backend, _, _]) = seeded();
        let (view, cx) = host(cx, Some(store));
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
        assert_eq!(depths(&view, cx), [0, 0]);
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(alpha, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(backend, cx)));
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "API", "Beta"]);
        assert_eq!(depths(&view, cx), [0, 1, 2, 0]);
        // Each row is drawn under its own selector.
        for name in ["Alpha", "Backend", "API", "Beta"] {
            let selector: &'static str = Box::leak(format!("projects-row-{name}").into_boxed_str());
            assert!(
                bounds(cx, selector).is_some(),
                "nothing drawn as {selector}"
            );
        }
    }

    #[gpui::test]
    fn a_collapsed_node_hides_its_subtree(cx: &mut TestAppContext) {
        let (store, [alpha, backend, _, _]) = seeded();
        let (view, cx) = host(cx, Some(store));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(alpha, cx)));
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "Beta"]);
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(backend, cx)));
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "API", "Beta"]);
        // Folding `Alpha` hides its whole subtree.
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(alpha, cx)));
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
    }

    #[gpui::test]
    fn a_child_added_through_the_handler_shows_under_its_parent(cx: &mut TestAppContext) {
        let (store, [alpha, _, _, _]) = seeded();
        let (view, cx) = host(cx, Some(store));
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(Some(alpha), window, cx)));
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "<draft>", "Beta"]);
        cx.update(|_, cx| {
            view.read_with(cx, |view, _| assert_eq!(view.rows[2].depth, 1));
        });
        commit(&view, "Frontend", cx);
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "Frontend", "Beta"]);
        cx.update(|_, cx| {
            view.read_with(cx, |view, _| assert_eq!(view.selected, view.rows[2].id()));
        });
    }

    #[gpui::test]
    fn adding_a_child_under_a_depth_3_node_leaves_the_tree_unchanged(cx: &mut TestAppContext) {
        let store = Store::in_memory().unwrap();
        let one = store.add_project("One", None).unwrap();
        let two = store.add_node(one, "Two").unwrap();
        let three = store.add_node(two, "Three").unwrap();
        let four = store.add_node(three, "Four").unwrap();
        let (view, cx) = host(cx, Some(store));
        for id in [one, two, three] {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        assert_eq!(rows(&view, cx), ["One", "Two", "Three", "Four"]);
        assert_eq!(depths(&view, cx), [0, 1, 2, 3]);
        let before = view.read_with(cx, |view, _| view.tree.clone());
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(Some(four), window, cx)));
        // Refused before any field opens: no draft, nothing to type into.
        cx.update(|_, cx| {
            view.read_with(cx, |view, _| assert!(view.editing.is_none()));
        });
        assert_eq!(rows(&view, cx), ["One", "Two", "Three", "Four"]);
        assert_eq!(view.read_with(cx, |view, _| view.tree.clone()), before);
        // The header's new project still opens its field: the limit is on
        // depth, not on adding.
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(None, window, cx)));
        assert_eq!(rows(&view, cx), ["<draft>", "One", "Two", "Three", "Four"]);
    }

    #[gpui::test]
    fn a_rename_through_the_handler_shows_in_the_rows(cx: &mut TestAppContext) {
        let (store, [alpha, backend, _, _]) = seeded();
        let (view, cx) = host(cx, Some(store));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(alpha, cx)));
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_rename(backend, window, cx)));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let input = view.editing.as_ref().unwrap().input.clone();
                let prefilled = input.read(cx).value().to_string();
                assert_eq!(prefilled, "Backend");
            })
        });
        commit(&view, "Server", cx);
        assert_eq!(rows(&view, cx), ["Alpha", "Server", "Beta"]);
        // A blank rename closes the field and writes nothing.
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_rename(alpha, window, cx)));
        commit(&view, "   ", cx);
        assert_eq!(rows(&view, cx), ["Alpha", "Server", "Beta"]);
    }

    #[gpui::test]
    fn open_folder_emits_the_projects_folder(cx: &mut TestAppContext) {
        let (store, [alpha, _, _, beta]) = seeded();
        let (view, cx) = host(cx, Some(store));
        let opened: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
        let seen = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ProjectsEvent, _| {
                if let ProjectsEvent::OpenFolder(path) = event {
                    seen.borrow_mut().push(path.clone());
                }
            })
            .detach();
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_folder(beta, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_folder(alpha, cx)));
        cx.run_until_parked();
        assert_eq!(*opened.borrow(), [PathBuf::from("/tmp/alpha")]);
    }

    #[gpui::test]
    fn a_folder_set_through_the_handler_is_kept_and_opens(cx: &mut TestAppContext) {
        let (store, [_, _, _, beta]) = seeded();
        let (view, cx) = host(cx, Some(store));
        let chosen = PathBuf::from("/tmp/beta-chosen");
        let folder = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.tree
                    .iter()
                    .find(|p| p.id == beta)
                    .unwrap()
                    .folder
                    .clone()
            })
        };
        assert_eq!(folder(cx).as_deref(), None);
        // Not a project: nothing is written.
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_folder(9_999, chosen.clone(), cx)));
        assert_eq!(folder(cx).as_deref(), None);
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_folder(beta, chosen.clone(), cx)));
        assert_eq!(folder(cx).as_deref(), Some("/tmp/beta-chosen"));
        let opened: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
        let seen = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ProjectsEvent, _| {
                if let ProjectsEvent::OpenFolder(path) = event {
                    seen.borrow_mut().push(path.clone());
                }
            })
            .detach();
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_folder(beta, cx)));
        cx.run_until_parked();
        assert_eq!(*opened.borrow(), [chosen]);
    }

    #[gpui::test]
    fn without_a_store_the_pane_says_it_is_unavailable(cx: &mut TestAppContext) {
        let (view, cx) = host(cx, None);
        assert!(bounds(cx, "projects-unavailable").is_some());
        assert!(bounds(cx, "projects-new-project").is_none());
        assert!(bounds(cx, "projects-tree").is_none());
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(None, window, cx)));
        cx.update(|_, cx| {
            view.read_with(cx, |view, _| assert!(view.editing.is_none()));
        });
    }

    // ── Status and notes ──────────────────────────────────────────────────

    /// Click what is drawn as `selector`.
    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let Some(at) = bounds(cx, selector) else {
            panic!("nothing is drawn as {selector}");
        };
        cx.simulate_click(at.center(), Modifiers::default());
        cx.run_until_parked();
    }

    /// The pane over the seeded store, `Alpha` expanded down to `API`.
    fn opened(
        cx: &mut TestAppContext,
        store: Store,
        [alpha, backend, _, _]: [i64; 4],
    ) -> (Entity<ProjectsView>, &mut VisualTestContext) {
        let (view, cx) = host(cx, Some(store));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(alpha, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(backend, cx)));
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "API", "Beta"]);
        (view, cx)
    }

    fn marked(view: &Entity<ProjectsView>, cx: &mut VisualTestContext) -> Vec<bool> {
        view.read_with(cx, |view, _| {
            view.rows.iter().map(|row| row.has_note).collect()
        })
    }

    #[gpui::test]
    fn clicking_the_second_dot_sets_in_progress_and_it_survives_a_reload(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let backend = ids[1];
        let (view, cx) = opened(cx, store, ids);
        // Four empty dots per row: nothing is set.
        for status in Status::all() {
            let selector: &'static str = Box::leak(
                format!("projects-status-{backend}-{}", status.as_str()).into_boxed_str(),
            );
            assert!(bounds(cx, selector).is_some(), "{selector} is drawn");
        }
        assert_eq!(view.read_with(cx, |view, _| view.rows[1].status), None);
        click(cx, "projects-status-2-InProgress");
        assert_eq!(
            view.read_with(cx, |view, _| view
                .store
                .as_ref()
                .unwrap()
                .status(backend)
                .unwrap()),
            Some(Status::InProgress)
        );
        cx.update(|_, cx| view.update(cx, |view, cx| view.reload(cx)));
        assert_eq!(
            view.read_with(cx, |view, _| view.rows[1].status),
            Some(Status::InProgress)
        );
        // The other rows keep theirs.
        assert_eq!(view.read_with(cx, |view, _| view.rows[0].status), None);
    }

    #[gpui::test]
    fn the_notes_chip_is_on_every_row_and_marked_only_where_a_note_is(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let [alpha, backend, _, _] = ids;
        store.save_note(backend, "Ship it", &[], &[]).unwrap();
        // A blank note is no note.
        store.save_note(alpha, "  \n", &[], &[]).unwrap();
        let (view, cx) = opened(cx, store, ids);
        for id in ids {
            let selector: &'static str =
                Box::leak(format!("projects-notes-chip-{id}").into_boxed_str());
            assert!(bounds(cx, selector).is_some(), "{selector} is drawn");
        }
        assert_eq!(marked(&view, cx), [false, true, false, false]);
    }

    #[gpui::test]
    fn saving_through_the_dialog_stores_the_note_and_closes_it(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let backend = ids[1];
        let (view, cx) = opened(cx, store, ids);
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_notes(backend, window, cx)));
        cx.run_until_parked();
        assert!(
            bounds(cx, "projects-notes").is_some(),
            "the dialog is drawn over the pane"
        );
        // The text area has the keyboard: typing goes into the note (a
        // simulated space carries no character, so a single word).
        cx.simulate_keystrokes("shipit");
        cx.run_until_parked();
        click(cx, "projects-notes-save");
        assert!(
            view.read_with(cx, |view, _| view.notes.is_none()),
            "the dialog closed"
        );
        let note = view.read_with(cx, |view, _| {
            view.store.as_ref().unwrap().note(backend).unwrap()
        });
        assert_eq!(note.text, "shipit");
        assert_eq!(marked(&view, cx), [false, true, false, false]);
        // Reopening shows what was saved.
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_notes(backend, window, cx)));
        cx.run_until_parked();
        let shown = view.read_with(cx, |view, cx| {
            view.notes.as_ref().unwrap().view.read(cx).text(cx)
        });
        assert_eq!(shown, "shipit");
    }

    #[gpui::test]
    fn saving_through_the_dialog_stores_the_files_and_reopening_shows_them(
        cx: &mut TestAppContext,
    ) {
        let (store, ids) = seeded();
        let backend = ids[1];
        let steps = ("steps.md".to_string(), b"one\ntwo\n".to_vec());
        let (view, cx) = opened(cx, store, ids);
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_notes(backend, window, cx)));
        cx.run_until_parked();
        // The prompt isn't driven: the file arrives as an import would.
        cx.update(|window, cx| {
            let dialog = view.read(cx).notes.as_ref().unwrap().view.clone();
            dialog.update(cx, |dialog, cx| {
                dialog.import_files(vec![steps.clone()], window, cx)
            })
        });
        click(cx, "projects-notes-save");
        assert!(
            view.read_with(cx, |view, _| view.notes.is_none()),
            "the dialog closed"
        );
        let files = view.read_with(cx, |view, _| {
            view.store.as_ref().unwrap().note(backend).unwrap().files
        });
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "steps.md");
        assert_eq!(files[0].data, b"one\ntwo\n");

        cx.update(|window, cx| view.update(cx, |view, cx| view.open_notes(backend, window, cx)));
        cx.run_until_parked();
        assert!(
            bounds(cx, "projects-notes-file-0").is_some(),
            "the saved file is drawn as a chip"
        );
        click(cx, "projects-notes-save");
        let files = view.read_with(cx, |view, _| {
            view.store.as_ref().unwrap().note(backend).unwrap().files
        });
        assert_eq!(files.len(), 1, "saving again keeps what was loaded");
        assert_eq!(files[0].data, b"one\ntwo\n");
    }

    #[gpui::test]
    fn cancelling_the_dialog_leaves_the_store_unchanged(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let backend = ids[1];
        store.save_note(backend, "Kept", &[], &[]).unwrap();
        let (view, cx) = opened(cx, store, ids);
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_notes(backend, window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("andmore");
        cx.run_until_parked();
        click(cx, "projects-notes-cancel");
        assert!(view.read_with(cx, |view, _| view.notes.is_none()));

        let note = view.read_with(cx, |view, _| {
            view.store.as_ref().unwrap().note(backend).unwrap()
        });
        assert_eq!(note.text, "Kept");
    }

    /// The header of a PNG and a byte that differs per image, as the dialog's
    /// own tests use; nothing decodes it here.
    fn png(fill: u8) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(std::iter::repeat_n(fill, 16));
        bytes
    }

    #[gpui::test]
    fn an_image_asked_by_the_dialog_reaches_the_workspace(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let backend = ids[1];
        let (view, cx) = opened(cx, store, ids);
        let asked: Rc<RefCell<Vec<Vec<u8>>>> = Rc::default();
        let seen = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ProjectsEvent, _| {
                if let ProjectsEvent::OpenImage(bytes) = event {
                    seen.borrow_mut().push(bytes.clone());
                }
            })
            .detach();
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_notes(backend, window, cx)));
        cx.run_until_parked();
        // An image pasted into the dialog, asked for as a double-click does.
        let image = Arc::new(Image::from_bytes(ImageFormat::Png, png(21)));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&image)));
        click(cx, "projects-notes-paste-image");
        assert!(
            bounds(cx, "projects-notes-image-0").is_some(),
            "the pasted image shows"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let dialog = view.notes.as_ref().unwrap().view.clone();
                dialog.update(cx, |dialog, cx| dialog.open_image(0, cx));
            })
        });
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), vec![png(21)]);
    }

    #[gpui::test]
    fn a_narrow_sidebar_still_draws_the_notes_chip(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let (view, cx) = opened(cx, store, ids);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(220.), gpui_kit::px(600.)));
        cx.run_until_parked();
        // Redrawn as the platform would after the resize.
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        assert_eq!(
            cx.update(|window, _| window.viewport_size().width),
            gpui_kit::px(220.),
            "the window is 220 px wide"
        );
        for id in ids {
            let chip: &'static str =
                Box::leak(format!("projects-notes-chip-{id}").into_boxed_str());
            let row: &'static str = Box::leak(
                format!(
                    "projects-row-{}",
                    rows(&view, cx)[ids.iter().position(|row| *row == id).unwrap()]
                )
                .into_boxed_str(),
            );
            let chip = bounds(cx, chip).unwrap_or_else(|| panic!("{chip} is drawn"));
            let row = bounds(cx, row).expect("the row is drawn");
            assert!(
                chip.right() <= row.right() && chip.left() >= row.left(),
                "{chip:?} stays inside its row {row:?}"
            );
            assert!(chip.size.width > gpui_kit::px(0.));
        }
    }

    #[gpui::test]
    fn each_status_dot_builds_its_own_tooltip_on_hover(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let backend = ids[1];
        let (_view, cx) = opened(cx, store, ids);
        // Each dot is bound to its own status's key, and the four differ.
        let keys = Status::all().map(super::status_key);
        let labels: Vec<String> = keys
            .iter()
            .map(|key| cx.update(|_, cx| crate::shared::language::text(cx, key)))
            .collect();
        assert_eq!(labels.len(), 4);
        for (i, label) in labels.iter().enumerate() {
            assert!(!label.is_empty(), "{label:?} for {}", keys[i]);
            assert!(!labels[..i].contains(label), "{label:?} twice");
        }
        let away = bounds(cx, "projects-row-Beta").unwrap().origin;
        for (status, label) in Status::all().into_iter().zip(labels) {
            let selector: &'static str = Box::leak(
                format!("projects-status-{backend}-{}", status.as_str()).into_boxed_str(),
            );
            let at = bounds(cx, selector).unwrap().center();
            let before = TOOLTIPS_BUILT.load(std::sync::atomic::Ordering::SeqCst);
            cx.simulate_mouse_move(at, None, Modifiers::default());
            cx.background_executor
                .advance_clock(Duration::from_millis(1_000));
            cx.run_until_parked();
            assert_eq!(
                TOOLTIPS_BUILT.load(std::sync::atomic::Ordering::SeqCst),
                before + 1,
                "resting on {selector} builds its tooltip ({label})"
            );
            // Off the dots, the next hover starts from nothing.
            cx.simulate_mouse_move(away, None, Modifiers::default());
            cx.run_until_parked();
        }
    }

    // ── Moving ────────────────────────────────────────────────────────────

    /// A store with `One > a, b` (`a > a1 > a2`) and `Two > x`: the ids in
    /// that order.
    fn movable() -> (Store, [i64; 7]) {
        let store = Store::in_memory().unwrap();
        let one = store.add_project("One", None).unwrap();
        let a = store.add_node(one, "a").unwrap();
        let b = store.add_node(one, "b").unwrap();
        let a1 = store.add_node(a, "a1").unwrap();
        let a2 = store.add_node(a1, "a2").unwrap();
        let two = store.add_project("Two", None).unwrap();
        let x = store.add_node(two, "x").unwrap();
        (store, [one, a, b, a1, a2, two, x])
    }

    /// The pane over a store, under the app's root as the app opens it: a
    /// refused move can then say why in a notification.
    fn rooted(
        store: Store,
        cx: &mut TestAppContext,
    ) -> (Entity<ProjectsView>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let view = cx.update(|cx| cx.new(|cx| ProjectsView::with_store(Some(store), cx)));
        let (_, cx) = cx.add_window_view({
            let view = view.clone();
            move |window, cx| gpui_kit::base::Root::new(view.clone(), window, cx)
        });
        (view, cx)
    }

    /// The pane over a movable store, everything expanded.
    fn expanded_view(
        cx: &mut TestAppContext,
        store: Store,
        [one, a, _, a1, _, two, ..]: [i64; 7],
    ) -> (Entity<ProjectsView>, &mut VisualTestContext) {
        let (view, cx) = rooted(store, cx);
        for id in [one, a, a1, two] {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        assert_eq!(rows(&view, cx), ["One", "a", "a1", "a2", "b", "Two", "x"]);
        assert_eq!(depths(&view, cx), [0, 1, 2, 3, 1, 0, 1]);
        (view, cx)
    }

    fn drop_on(
        view: &Entity<ProjectsView>,
        cx: &mut VisualTestContext,
        dragged: i64,
        target: i64,
        place: DropPlace,
    ) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.drop_node(dragged, target, place, window, cx)
            })
        });
        cx.run_until_parked();
    }

    fn tree(
        view: &Entity<ProjectsView>,
        cx: &mut VisualTestContext,
    ) -> Vec<gentle_core::projects::Project> {
        view.read_with(cx, |view, _| view.tree.clone())
    }

    #[gpui::test]
    fn dropping_a_subtask_on_a_tasks_middle_makes_it_that_tasks_child(cx: &mut TestAppContext) {
        let (store, ids) = movable();
        let [_, _, b, a1, a2, _, _] = ids;
        let (view, cx) = expanded_view(cx, store, ids);
        drop_on(&view, cx, a1, b, DropPlace::Into);
        assert_eq!(rows(&view, cx), ["One", "a", "b", "a1", "a2", "Two", "x"]);
        assert_eq!(depths(&view, cx), [0, 1, 1, 2, 3, 0, 1]);
        // The store holds the new parent, and the moved node is selected.
        let one = &tree(&view, cx)[0];
        assert_eq!(one.children[1].id, b);
        assert_eq!(one.children[1].children[0].id, a1);
        assert_eq!(one.children[1].children[0].children[0].id, a2);
        assert_eq!(view.read_with(cx, |view, _| view.selected), Some(a1));
        // It survives reading the store again.
        cx.update(|_, cx| view.update(cx, |view, cx| view.reload(cx)));
        assert_eq!(rows(&view, cx), ["One", "a", "b", "a1", "a2", "Two", "x"]);
    }

    #[gpui::test]
    fn dropping_before_or_after_a_sibling_reorders_the_rows(cx: &mut TestAppContext) {
        let (store, ids) = movable();
        let [one, a, b, _, _, _, _] = ids;
        let (view, cx) = expanded_view(cx, store, ids);
        drop_on(&view, cx, b, a, DropPlace::Before);
        assert_eq!(rows(&view, cx), ["One", "b", "a", "a1", "a2", "Two", "x"]);
        drop_on(&view, cx, b, a, DropPlace::After);
        assert_eq!(rows(&view, cx), ["One", "a", "a1", "a2", "b", "Two", "x"]);
        // On its own project's middle: the last of its roots, so `b`, now
        // first, goes back to the end.
        drop_on(&view, cx, b, a, DropPlace::Before);
        assert_eq!(rows(&view, cx), ["One", "b", "a", "a1", "a2", "Two", "x"]);
        drop_on(&view, cx, b, one, DropPlace::Into);
        assert_eq!(rows(&view, cx), ["One", "a", "a1", "a2", "b", "Two", "x"]);
        assert_eq!(depths(&view, cx), [0, 1, 2, 3, 1, 0, 1]);
    }

    #[gpui::test]
    fn a_drop_past_the_last_level_or_into_another_project_changes_nothing(cx: &mut TestAppContext) {
        let (store, ids) = movable();
        let [_, a, b, a1, a2, two, x] = ids;
        let (view, cx) = expanded_view(cx, store, ids);
        let before = tree(&view, cx);
        let shown = rows(&view, cx);
        // `a` holds two levels below it: under `b` its `a2` would sit at the
        // fifth level.
        for (dragged, target, place) in [
            (a, b, DropPlace::Into),
            (a, a2, DropPlace::Into),
            (a1, a, DropPlace::Into),
            (a, x, DropPlace::Into),
            (a, x, DropPlace::Before),
            (a1, two, DropPlace::Into),
            (a1, two, DropPlace::Before),
        ] {
            drop_on(&view, cx, dragged, target, place);
            assert_eq!(rows(&view, cx), shown, "{dragged} on {target}");
            assert_eq!(tree(&view, cx), before, "{dragged} on {target}");
        }
        assert_eq!(view.read_with(cx, |view, _| view.drag_over), None);
    }

    #[gpui::test]
    fn a_project_row_never_starts_a_drag_and_a_node_lands_where_it_is_dropped(
        cx: &mut TestAppContext,
    ) {
        let (store, ids) = movable();
        let [_, a, b, _, _, _, x] = ids;
        let (view, cx) = expanded_view(cx, store, ids);
        let on = |cx: &mut VisualTestContext, name: &str| -> Point<gpui_kit::Pixels> {
            let selector: &'static str = Box::leak(format!("projects-row-{name}").into_boxed_str());
            bounds(cx, selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"))
                .center()
        };
        let pressing = MouseButton::Left;
        let (one, a_row, other) = (on(cx, "One"), on(cx, "a"), on(cx, "x"));
        // Pressing a project row and moving drags nothing.
        cx.simulate_mouse_down(one, pressing, Modifiers::default());
        cx.simulate_mouse_move(one + point(px(20.), px(0.)), pressing, Modifiers::default());
        cx.run_until_parked();
        assert!(
            !cx.update(|_, cx| cx.has_active_drag()),
            "a project row isn't draggable"
        );
        cx.simulate_mouse_up(one, pressing, Modifiers::default());
        cx.run_until_parked();
        // A node row does, and resting on the middle of another row hints
        // that it takes the node as its child.
        let b_row = on(cx, "b");
        cx.simulate_mouse_down(b_row, pressing, Modifiers::default());
        cx.simulate_mouse_move(
            a_row + point(px(20.), px(0.)),
            pressing,
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.has_active_drag()), "a node row drags");
        cx.simulate_mouse_move(a_row, pressing, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| (view.drag_over, view.drop_hint(a))),
            (Some((b, a, DropPlace::Into)), Some(DropPlace::Into))
        );
        // Its upper quarter: before it.
        let top = bounds(cx, "projects-row-a").unwrap().origin + point(px(60.), px(2.));
        cx.simulate_mouse_move(top, pressing, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| (view.drag_over, view.drop_hint(a))),
            (Some((b, a, DropPlace::Before)), Some(DropPlace::Before))
        );
        // Another project's row takes nothing: no hint, and the drop there
        // changes nothing.
        cx.simulate_mouse_move(other, pressing, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| (view.drag_over, view.drop_hint(x))),
            (Some((b, x, DropPlace::Into)), None)
        );
        let before = tree(&view, cx);
        cx.simulate_mouse_up(other, pressing, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(tree(&view, cx), before);
        assert_eq!(rows(&view, cx), ["One", "a", "a1", "a2", "b", "Two", "x"]);
        assert_eq!(view.read_with(cx, |view, _| view.drag_over), None);
    }
}
