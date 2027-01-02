//! The Projects sidebar pane: several projects, each linked to a folder,
//! with nested nodes up to four levels, kept in SQLite ([`Store`]). Its rows
//! follow the Files tree's: chevron, indentation, icon, truncated label,
//! hover and selection, and an inline name field for adding and renaming.

pub mod notes_dialog;
mod store;
pub use store::{Status, Store};

use gentle_core::tasks_db_path;
use notes_dialog::{NotesDialog, SOFT_WHITE};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gentle_core::projects::{self, Project, Rollup};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use store::Source;

use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The Files tree's row frame: same 26 px height and indentation, so both
/// trees line up in the sidebar.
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
        OpenFolder,
        Delete,
        ChooseFolder,
        RemoveFolder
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
    /// Show this attached file of a note (`name`, bytes) in a file pane.
    OpenFile { name: String, bytes: Vec<u8> },
    /// Show the Notes dialog of the node `id` over the window: its owner
    /// hosts it and handles what it asks for.
    Notes { id: i64, view: Entity<NotesDialog> },
    /// The pane opened `path`, a database recorded for the workspace but
    /// not its own: its owner tells the user, who may close it.
    AnotherDatabase(PathBuf),
}

/// A node row being dragged, to land on another row of its project; with
/// it the store it started in ([`Self::generation`]), so a drag that
/// outlives a store change is refused by the rows of the next one.
struct NodeDrag {
    id: i64,
    name: String,
    generation: u64,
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
    /// A leaf's status; `None` for a node with children (and the draft),
    /// which shows `rollup` instead.
    status: Option<Status>,
    /// What a node with children shows: its descendants' statuses summed
    /// up; `None` for a leaf and the draft.
    rollup: Option<Rollup>,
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

/// The pane of one workspace ([`ProjectsView::new`]).
pub struct ProjectsView {
    /// `None` without a workspace of this computer, or when its database
    /// couldn't open or be created: the pane then says it is unavailable.
    store: Option<Store>,
    /// The workspace whose files the pane keeps, under its `.project-tasks`.
    root: Option<PathBuf>,
    /// The list comes from a database picked with Open project tasks db
    /// (or recorded from one), not the workspace's own: an empty list then
    /// says the selected database holds nothing for this project.
    picked: bool,
    /// The user closed the database ([`Self::close_database`]): nothing is
    /// open nor blank until the pane is re-rooted. Without a store for
    /// any other reason the pane is unavailable instead.
    closed: bool,
    /// The path of the open database, for the owner to show.
    database: Option<PathBuf>,
    /// A database of another folder just opened, not told to the owner yet.
    another: Option<PathBuf>,
    /// The whole tree, read again from the store after every change.
    tree: Vec<Project>,
    /// The last read failed: the rows shown are the last good list, so a
    /// change that replaces everything (Load example, Delete all) is refused
    /// until a read says what the database holds.
    unread: bool,
    /// Counted up on every store change ([`Self::reset_list`]): what a
    /// confirmation or a folder pick started on is known by it.
    generation: u64,
    /// Whether the shown tab works on another machine, as last told by the
    /// owner ([`Self::on_another_machine`]); `None` until then.
    elsewhere: Option<bool>,
    expanded: HashSet<i64>,
    /// The row actions apply to.
    selected: Option<i64>,
    /// The visible tree, flattened; rebuilt when the tree or expansion change.
    rows: Vec<Row>,
    editing: Option<Editing>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// While a node is dragged: it, the row under the pointer and where on
    /// it; every row draws its hint from this.
    drag_over: Option<(i64, i64, DropPlace)>,
}

impl EventEmitter<ProjectsEvent> for ProjectsView {}

impl ProjectsView {
    /// The pane of the workspace whose root folder is `root`: it opens the
    /// database `store::resolve` picks, an empty local one created at once
    /// when the workspace has none. `None` without a workspace of this
    /// computer: the unavailable pane.
    pub fn new(root: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut this = Self::with_store(None, cx);
        this.reroot(root, cx);
        this
    }

    /// Keep the files of another workspace: the pane opens the database
    /// `store::resolve` picks for `root`, as `Self::new` does, dropping
    /// the list, expansion and selection of the last one.
    pub fn reroot(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        let found = root.as_deref().map(store::resolve);
        let picked = matches!(&found, Some(found) if found.source == Source::Recorded);
        // Created now, so it is recorded below.
        let created = found
            .as_ref()
            .filter(|found| found.source == Source::Blank)
            .map(|found| found.path.clone());
        self.another = None;
        if let Some(found) = found.as_ref()
            && found.source == Source::Recorded
            && root.as_deref().is_some_and(|root| {
                found.path != store::local_db(root) && !store::same_project(&found.path, root)
            })
        {
            // Kept to be told when the pane is drawn ([`Self::render`]): an
            // event of its own construction reaches nobody, not even the
            // owner mounting it.
            self.another = Some(found.path.clone());
        }
        self.closed = false;
        self.database = found.as_ref().map(|found| found.path.clone());
        self.store = match found {
            // The workspace has no database yet: its own, empty one is created
            // now, so every change lands in that file.
            Some(found) if found.source == Source::Blank => root.as_deref().and_then(|root| {
                std::fs::create_dir_all(root.join(tasks_db_path::FOLDER))
                    .ok()
                    .and_then(|()| Store::open(found.path).ok())
            }),
            Some(found) => Store::open(found.path).ok(),
            None => None,
        };
        // The database the pane just created is the last known one, as one
        // picked by hand is; a record that can't be written changes nothing,
        // since the workspace's own database is found without it.
        if let Some(created) = created
            && self.store.is_some()
            && let Some(root) = root.as_deref()
        {
            let _ = store::record(root, &created);
        }
        self.root = root;
        self.picked = picked;
        // A database that didn't open isn't shown as the one in use.
        if self.store.is_none() {
            self.database = None;
        }
        // The list shown is the new store's or nothing: a row of the old one
        // must not stay to be acted on in the new database.
        self.reset_list();
        self.picked = picked;
        self.editing = None;
        self.drag_over = None;
        self.reload(cx);
    }

    /// The tree's focus, for the owner to hand the keyboard to it.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The owner tells whether the shown tab works on another machine:
    /// `true` when that changed since the last time, when the owner re-roots
    /// the pane (a tab change emits no root change of its own). The first
    /// tell changes nothing: the pane was built for the machine shown.
    pub fn on_another_machine(&mut self, elsewhere: bool) -> bool {
        let changed = self.elsewhere == Some(!elsewhere);
        self.elsewhere = Some(elsewhere);
        changed
    }

    /// The workspace whose files the pane keeps (`None`: the unavailable
    /// pane, over no workspace of this computer).
    pub fn root(&self) -> Option<&std::path::Path> {
        self.root.as_deref()
    }

    /// The path shown in the footer as the database in use (tests).
    #[cfg(test)]
    pub fn database_path(&self) -> Option<&std::path::Path> {
        self.database.as_deref()
    }

    /// Close the open database: nothing is open nor blank, so no change
    /// lands anywhere, until the pane is re-rooted. Nothing is written.
    pub fn close_database(&mut self, cx: &mut Context<Self>) {
        self.store = None;
        self.database = None;
        self.closed = true;
        self.editing = None;
        self.drag_over = None;
        self.reset_list();
        cx.notify();
    }

    /// The names of the main tasks listed (for tests of the workspace dock).
    #[cfg(test)]
    pub fn listed_projects(&self) -> Vec<String> {
        self.tree
            .iter()
            .map(|project| project.name.clone())
            .collect()
    }

    /// The pane over a store already open (`None`: the unavailable pane).
    pub fn with_store(store: Option<Store>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            store,
            root: None,
            picked: false,
            closed: false,
            database: None,
            another: None,
            tree: Vec::new(),
            unread: false,
            generation: 0,
            elsewhere: None,
            expanded: HashSet::new(),
            selected: None,
            rows: Vec::new(),
            editing: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            drag_over: None,
        };
        this.reload(cx);
        this
    }

    /// Read the tree from the store again and drop what no longer exists. A
    /// read that fails keeps the list shown and marks it unread.
    fn reload(&mut self, cx: &mut Context<Self>) {
        match self.store.as_ref().map(Store::tree) {
            Some(Ok(tree)) => {
                self.tree = tree;
                self.unread = false;
            }
            Some(Err(_)) => self.unread = true,
            None => {
                self.tree.clear();
                self.unread = false;
            }
        }
        if self.unread {
            // The rows stay as drawn: rebuilding them would ask the store
            // once per row and wait out the lock each time.
            cx.notify();
            return;
        }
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
            rollup: None,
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
                rollup: None,
                has_note: false,
            });
            if new == Some(Some(id)) {
                pending = Some(depth + 1);
            }
        }
        if let Some(at) = pending {
            rows.push(draft(at, false));
        }
        // Every status is read once with the tree: a node with children
        // shows the summary of its descendants, a leaf its own status. Each
        // note mark is read per row.
        if let Some(store) = self.store.as_ref() {
            let statuses = store.statuses().unwrap_or_default();
            let mut rollups = rollups(&self.tree, &statuses);
            for row in &mut rows {
                let Some(id) = row.id() else {
                    continue;
                };
                if let Some(rollup) = rollups.remove(&id) {
                    row.rollup = Some(rollup);
                } else {
                    row.status = statuses.get(&id).copied();
                }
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
                // It lands at the target's depth; its subtree hangs below.
                if on.depth + from.height > projects::MAX_DEPTH {
                    return Err(Refusal::TooDeep);
                }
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

    /// A dragged node let go on the row `id`: nothing once the store
    /// changed under the drag (its id means another row there, or none),
    /// else as [`Self::drop_node`], where `drag_over` says or into it.
    fn drop_dragged(
        &mut self,
        drag: &NodeDrag,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if drag.generation != self.generation {
            self.drag_over = None;
            return;
        }
        let place = self
            .drag_over
            .filter(|(_, row, _)| *row == id)
            .map_or(DropPlace::Into, |(_, _, place)| place);
        self.drop_node(drag.id, id, place, window, cx);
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

    /// The Notes dialog of the visible node `id`, showing its saved note,
    /// handed to the owner ([`ProjectsEvent::Notes`]) to host over the
    /// window; it replaces one already open.
    pub fn open_notes(&mut self, id: i64, cx: &mut Context<Self>) {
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
        let view = cx.new(|cx| NotesDialog::new(title, text, images, files, cx));
        cx.emit(ProjectsEvent::Notes { id, view });
    }

    /// Save what the dialog hands over as the note of `id`: `true` once
    /// saved, for the owner to close the dialog. A failed save says why and
    /// returns `false`, keeping the dialog open.
    pub fn save_notes(
        &mut self,
        id: i64,
        text: String,
        images: Vec<Vec<u8>>,
        files: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(store) = self.store.as_ref() else {
            let reason = language::text(cx, "projects.notes.not_on_this_computer");
            window.push_notification(Notification::error(reason), cx);
            return false;
        };
        if let Err(error) = store.save_note(id, &text, &images, &files) {
            let reason =
                language::text(cx, "projects.notes.save_failed").replace("{}", &error.to_string());
            window.push_notification(Notification::error(reason), cx);
            return false;
        }
        self.reload(cx);
        true
    }

    /// Remove every main task with its subtasks, statuses, notes, images and
    /// files: what "Delete all" writes. It can't be undone, so with content
    /// on the pane the app's confirmation asks first and cancelling writes
    /// nothing ([`Self::delete_all_now`] is what it agrees to). An empty
    /// pane has nothing to do.
    pub fn delete_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        // Read first: what is replaced is what the database holds now.
        self.reload(cx);
        if self.refuses_replacing(window, cx) || self.tree.is_empty() {
            return;
        }
        self.confirm(
            "projects.delete_all_confirm_title",
            "projects.delete_all_confirm_why",
            "projects.delete_all",
            Self::delete_all_now,
            window,
            cx,
        );
    }

    /// Delete all without asking.
    pub fn delete_all_now(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if store.delete_all().is_err() {
            return;
        }
        self.expanded.clear();
        self.selected = None;
        self.reload(cx);
    }

    /// Replace the pane's content with the saved example tree, its rows
    /// shown at once. With content on the pane the app's confirmation asks
    /// first, since what the list holds can't be recovered; an empty pane
    /// loads without asking.
    pub fn load_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        // Read first: an empty list is loaded without asking only once a read
        // says the database is empty.
        self.reload(cx);
        if self.refuses_replacing(window, cx) {
            return;
        }
        if self.tree.is_empty() {
            self.load_example_now(cx);
            return;
        }
        self.confirm(
            "projects.load_example_confirm_title",
            "projects.load_example_confirm_why",
            "projects.load_example",
            Self::load_example_now,
            window,
            cx,
        );
    }

    /// Whether the pane refuses to replace its content because the list
    /// can't be read: it says so once, here where there is a window.
    fn refuses_replacing(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.unread {
            return false;
        }
        window.push_notification(
            Notification::error(language::text(cx, "projects.read_failed")),
            cx,
        );
        true
    }

    /// Load the example without asking.
    pub fn load_example_now(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if store.load_example().is_err() {
            return;
        }
        self.expanded.clear();
        self.selected = None;
        self.reload(cx);
    }

    /// Ask for a `project-tasks.db` to show instead. The workspace's
    /// `.project-tasks` folder is created first, so there is somewhere to
    /// look, and the prompt names the default file (the system dialog
    /// opens where it wants); cancelling changes nothing, and the file
    /// chosen goes through [`Self::open_db_at`].
    pub fn open_db(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let default = root
            .join(tasks_db_path::FOLDER)
            .join(tasks_db_path::LOCAL_DB);
        let _ = std::fs::create_dir_all(root.join(tasks_db_path::FOLDER));
        let prompt =
            language::text(cx, "projects.open_db_prompt").replace("{}", &default.to_string_lossy());
        let generation = self.generation;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let Some(picked) = paths.pop() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.db_picked(generation, picked, window, cx)
            });
        })
        .detach();
    }

    /// The file chosen in the prompt of [`Self::open_db`]: opened for the
    /// store that asked, or nothing once the store changed meanwhile, as
    /// [`Self::folder_picked`].
    pub fn db_picked(
        &mut self,
        generation: u64,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        self.open_db_at(path, window, cx)
    }

    /// Show the database at `path` from now on, remembering it in the
    /// workspace's `tasks-db-path.json`: `true` once both happened. Only a
    /// file that already carries this app's schema is taken, looked at
    /// read-only first; any other file (not a database, or another program's
    /// database) is left as it is and says why in a notice, as does a record
    /// that can't be written (`false`).
    pub fn open_db_at(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let store = match Store::open_existing(&path) {
            Ok(Some(_)) => Store::open(path.clone()),
            Ok(None) => Err(store::Error::NotOurs),
            Err(error) => Err(error),
        };
        let store = match store {
            Ok(store) => store,
            Err(error) => {
                return Self::open_db_failed(Self::open_db_error(&error, cx), window, cx);
            }
        };
        let recorded = self
            .root
            .as_deref()
            .map_or(Err(String::from("no workspace")), |root| {
                store::record(root, &path)
            });
        if let Err(error) = recorded {
            return Self::open_db_failed(
                language::text(cx, "projects.open_db_failed").replace("{}", &error),
                window,
                cx,
            );
        }
        // Another project's database, as one recorded is on start-up: told
        // when the pane is drawn, so the user can close it.
        self.another = self
            .root
            .as_deref()
            .filter(|root| path != store::local_db(root) && !store::same_project(&path, root))
            .map(|_| path.clone());
        self.store = Some(store);
        self.database = Some(path);
        self.closed = false;
        self.picked = true;
        self.reset_list();
        self.reload(cx);
        true
    }

    /// Drop the list shown, for a store change: tree, rows, the unread
    /// mark, the expansion and the selection of the old store.
    fn reset_list(&mut self) {
        self.tree.clear();
        self.rows.clear();
        self.unread = false;
        self.expanded.clear();
        self.selected = None;
        self.generation += 1;
    }

    /// Which store the pane shows, counted from its building: it changes on
    /// every store change (for tests).
    #[cfg(test)]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Say why an Open project tasks db choice didn't open, `reason` being
    /// the whole notice.
    fn open_db_failed(reason: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        window.push_notification(Notification::error(reason), cx);
        cx.notify();
        false
    }

    /// The notice for a database that didn't open: a file that isn't this
    /// app's has its own text, the rest say the store's reason.
    fn open_db_error(error: &store::Error, cx: &App) -> String {
        match error {
            store::Error::NotOurs => language::text(cx, "projects.open_db_not_ours"),
            error => {
                language::text(cx, "projects.open_db_failed").replace("{}", &error.to_string())
            }
        }
    }

    /// The app's confirmation dialog (the one deleting a workspace asks
    /// with): `title`, `why` and the agreeing button `ok` from the catalogs;
    /// agreeing runs `then` on the pane, cancelling writes nothing.
    fn confirm(
        &mut self,
        title: &'static str,
        why: &'static str,
        ok: &'static str,
        then: fn(&mut Self, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let generation = self.generation;
        let (title, why) = (language::text(cx, title), language::text(cx, why));
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(language::text(cx, ok))
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                // Only on the store that was shown when it asked: a workspace
                // switch meanwhile changes nothing.
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.generation == generation {
                            then(this, cx);
                        }
                    });
                    true
                })
        });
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

    /// Ask for a folder to link to the project `id` with the app's
    /// directory prompt; cancelling changes nothing, and the folder chosen
    /// goes through [`Self::folder_chosen`].
    pub fn choose_folder(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = language::text(cx, "projects.choose_folder_prompt");
        let generation = self.generation;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let picked = paths.pop();
            let _ = this.update_in(cx, |this, _, cx| {
                this.folder_picked(generation, id, picked, cx)
            });
        })
        .detach();
    }

    /// [`Self::folder_chosen`] for the picker of [`Self::choose_folder`]: only
    /// while `generation` is still the pane's, so a pick that outlived a
    /// workspace switch links nothing in the new store.
    pub fn folder_picked(
        &mut self,
        generation: u64,
        id: i64,
        folder: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.generation == generation {
            self.folder_chosen(id, folder, cx);
        }
    }

    /// Link the project `id` to `folder`, or unlink it (`None`), keeping the
    /// selection and the expansion; an unknown project changes nothing.
    pub fn folder_chosen(&mut self, id: i64, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        if store
            .set_folder(
                id,
                folder
                    .as_ref()
                    .map(|path| path.to_string_lossy())
                    .as_deref(),
            )
            .is_err()
        {
            return;
        }
        self.reload(cx);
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

    fn choose_folder_action(
        &mut self,
        _: &ChooseFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.selected;
        if let Some(id) = id {
            self.choose_folder(id, window, cx);
        }
    }

    fn remove_folder_action(&mut self, _: &RemoveFolder, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected;
        if let Some(id) = id {
            self.folder_chosen(id, None, cx);
        }
    }

    fn delete_selected(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected;
        if let Some(id) = id {
            self.delete(id, cx);
        }
    }

    /// The right-click menu for the row `id`: add a child (under the depth
    /// limit), rename, a project's folder (choose it, open it once set,
    /// remove it), delete. Items dispatch the pane's actions.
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
        let menu = if node.is_project && node.folder.is_some() {
            menu.item(item(
                "projects.menu_open_folder",
                IconName::FolderOpen,
                Box::new(OpenFolder),
            ))
        } else {
            menu
        };
        let menu = if node.is_project {
            let key = if node.folder.is_some() {
                "projects.menu_change_folder"
            } else {
                "projects.menu_choose_folder"
            };
            menu.item(item(key, IconName::FolderPlus, Box::new(ChooseFolder)))
        } else {
            menu
        };
        let menu = if node.is_project && node.folder.is_some() {
            menu.item(item(
                "projects.menu_remove_folder",
                IconName::FolderMinus,
                Box::new(RemoveFolder),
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
            .debug_selector(move || id.into())
            .ghost()
            .xsmall()
            .icon(Icon::new(icon))
            .tooltip(tooltip)
    }

    /// The path of the open database, where the Files panel shows its
    /// branch: whole, however long, the footer growing to hold every line.
    /// None with no database open.
    fn render_footer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let path = self.database.as_ref()?;
        let text = language::text(cx, "projects.database_path")
            .replace("{path}", &path.display().to_string());
        Some(
            h_flex()
                .debug_selector(|| "projects-database-path".into())
                .flex_none()
                .items_start()
                .mx_2()
                .mb_2()
                .px_2()
                .py_1p5()
                .gap_1p5()
                .rounded_lg()
                .bg(ui::surface())
                .text_xs()
                .text_color(ui::muted())
                .child(
                    // line of a path that wraps, not above it.
                    // line of a path that wraps, not above it.
                    h_flex()
                        .debug_selector(|| "projects-database-path-icon".into())
                        .flex_none()
                        .h(rems(1.))
                        .mt(px(2.))
                        .items_center()
                        .child(
                            Icon::new(IconName::Database)
                                .xsmall()
                                .text_color(ui::champagne()),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "projects-database-path-text".into())
                        .min_w_0()
                        .child(text),
                ),
        )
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
        // A node with children is a folder; without any, a sheet.
        let (icon, kind) = if node.is_project || node.has_children {
            (IconName::Folder, "folder")
        } else {
            (IconName::File, "file")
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
        .child(
            div()
                .debug_selector(move || format!("projects-row-icon-{kind}-{id}"))
                // A sheet takes the "Shortcuts" chip's idle color; a folder
                // takes the foreground like a main task's name.
                .child(Icon::new(icon).small().text_color(if kind == "file" {
                    ui::info()
                } else {
                    ui::fg()
                })),
        );
        if renaming {
            return shell.children(self.render_name_field(cx));
        }
        let menu_id = id;
        shell
            .child(self.render_status(id, row, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(13. / 16.))
                    // A main task, and every folder (a node with children), in
                    // the foreground; the sheets under them softer.
                    .text_color(if kind == "folder" {
                        ui::fg()
                    } else {
                        ui::muted()
                    })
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
                        generation: self.generation,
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
                this.drop_dragged(drag, id, window, cx)
            }))
    }

    /// The four status circles of the node `id`: a leaf's radio group, the
    /// set one filled, a click setting that status; a node with children
    /// shows check circles filled per the summary of its descendants, which
    /// take no click.
    fn render_status(&self, id: i64, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        match row.rollup {
            Some(rollup) => self.render_rollup(id, rollup),
            None => self.render_radio(id, row.status, cx),
        }
    }

    /// A leaf's four status circles: a radio group, the set one filled; a
    /// click sets that status.
    fn render_radio(&self, id: i64, status: Option<Status>, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .id(SharedString::from(format!("projects-status-group-{id}")))
            .role(Role::RadioGroup)
            .flex_none()
            .gap(CIRCLE_GAP)
            .children(Status::all().map(|candidate| {
                let set = status == Some(candidate);
                let key = status_key(candidate);
                status_circle(id, candidate, set)
                    .role(Role::RadioButton)
                    .aria_toggled(if set { Toggled::True } else { Toggled::False })
                    .cursor_pointer()
                    .tooltip(move |window, cx| status_tooltip(key, window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_status(id, candidate, cx)))
            }))
            .into_any_element()
    }

    /// A parent's four circles: checkboxes, checked per the summary of its
    /// descendants (several may be), each saying what it stands for. Nothing
    /// takes a click: the summary follows the descendants alone.
    fn render_rollup(&self, id: i64, rollup: Rollup) -> AnyElement {
        h_flex()
            .id(SharedString::from(format!("projects-status-group-{id}")))
            .role(Role::Group)
            .flex_none()
            .gap(CIRCLE_GAP)
            .children(
                Status::all()
                    .into_iter()
                    .zip(rollup.circles())
                    .map(|(circle, checked)| {
                        status_circle(id, circle, checked)
                            .role(Role::CheckBox)
                            .aria_toggled(if checked {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .tooltip(move |window, cx| {
                                status_tooltip(rollup_key(circle), window, cx)
                            })
                    }),
            )
            .into_any_element()
    }

    /// The row's Notes chip, marked (accented, in a marked wrapper) when the
    /// node has a note; it opens the note's dialog.
    fn render_notes(&self, id: i64, has_note: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = if has_note {
            "projects.notes.has_note"
        } else {
            "projects.notes.open"
        };
        let chip = ui::chip(
            language::text(cx, "projects.notes.open"),
            if has_note { ui::accent() } else { ui::muted() },
        );
        div()
            .id(SharedString::from(format!("projects-notes-chip-{id}")))
            .debug_selector(move || format!("projects-notes-chip-{id}"))
            .flex_none()
            .cursor_pointer()
            .tooltip(move |window, cx| ui::tooltip(language::text(cx, key)).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.open_notes(id, cx)))
            .child(match has_note {
                true => div()
                    .debug_selector(move || format!("projects-notes-chip-{id}-marked"))
                    .child(chip)
                    .into_any_element(),
                false => chip.into_any_element(),
            })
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
            let (key, selector) = if self.picked {
                ("projects.empty_picked", "projects-empty-picked")
            } else {
                ("projects.empty", "projects-empty")
            };
            empty_state(IconName::FolderOpen, language::text(cx, key))
                .debug_selector(move || selector.into())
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
            .on_action(cx.listener(Self::open_folder_action))
            .on_action(cx.listener(Self::choose_folder_action))
            .on_action(cx.listener(Self::remove_folder_action))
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
        if let Some(path) = self.another.take() {
            cx.emit(ProjectsEvent::AnotherDatabase(path));
        }
        if self.closed {
            return v_flex()
                .debug_selector(|| "projects-no-database".into())
                // A drawn element with the pane's focus, so the keyboard
                // lands on it and not on nothing.
                .track_focus(&self.focus)
                .size_full()
                .min_h_0()
                .p_4()
                .gap_2()
                .text_xs()
                .text_color(ui::muted())
                .child(Icon::new(IconName::Folder).small())
                .child(language::text(cx, "projects.no_database"))
                .child(
                    ActionButton::new("projects-open-database")
                        .debug_selector(|| "projects-open-database".into())
                        .outline()
                        .small()
                        .label(language::text(cx, "projects.open_db"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_db(window, cx))),
                )
                .into_any_element();
        }
        if self.store.is_none() {
            return v_flex()
                .debug_selector(|| "projects-unavailable".into())
                // A drawn element with the pane's focus, so the keyboard
                // lands on it and not on nothing.
                .track_focus(&self.focus)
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
                    "projects-new-example",
                    IconName::BookOpen,
                    language::text(cx, "projects.load_example"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.load_example(window, cx))),
            )
            .child(
                Self::header_button(
                    "projects-delete-all",
                    IconName::Trash,
                    language::text(cx, "projects.delete_all"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.delete_all(window, cx))),
            )
            .child(
                Self::header_button(
                    "projects-open-db",
                    IconName::Database,
                    language::text(cx, "projects.open_db"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_db(window, cx))),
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
            .children(self.render_footer(cx))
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

/// The tooltip key of each of a parent's circles: the rule it stands for.
fn rollup_key(circle: Status) -> &'static str {
    match circle {
        Status::NotStarted => "projects.status.some_not_started",
        Status::InProgress => "projects.status.some_in_progress",
        Status::Finished => "projects.status.some_finished",
        Status::Cancelled => "projects.status.some_cancelled",
    }
}

/// Every node of the tree that has children, with the summary of its
/// descendants' statuses; a status nobody stored reads Not Started.
fn rollups(tree: &[Project], statuses: &HashMap<i64, Status>) -> HashMap<i64, Rollup> {
    let status_of = |id: i64| statuses.get(&id).copied().unwrap_or(Status::NotStarted);
    let mut out = HashMap::new();
    for project in tree {
        if !project.children.is_empty() {
            out.insert(
                project.id,
                projects::rollup_children(&project.children, &status_of),
            );
        }
        rollups_below(&project.children, &status_of, &mut out);
    }
    out
}

fn rollups_below(
    nodes: &[projects::Node],
    status_of: &impl Fn(i64) -> Status,
    out: &mut HashMap<i64, Rollup>,
) {
    for node in nodes {
        if !node.children.is_empty() {
            out.insert(
                node.id,
                projects::rollup_children(&node.children, status_of),
            );
        }
        rollups_below(&node.children, status_of, out);
    }
}

/// The status circles' size, spacing and ring, as the status-circles
/// mockup draws them.
const CIRCLE: Rems = rems(10. / 16.);
const CIRCLE_GAP: Pixels = px(4.);
const CIRCLE_RING: Pixels = px(1.5);

/// The color of each status circle by its position: white, yellow, green
/// and red, from the app's semantic tokens, each at the brightness chosen
/// for it (a share of the token's color, so it still follows the theme).
fn status_color(status: Status) -> Hsla {
    match status {
        Status::NotStarted => dim(ui::fg(), 0.96).opacity(SOFT_WHITE),
        Status::InProgress => dim(ui::warning(), 1.5).opacity(0.72),
        Status::Finished => dim(ui::success(), 0.75),
        Status::Cancelled => dim(ui::danger(), 0.77),
    }
}

/// `color` with its light scaled to `factor` (clamped to full) and its
/// alpha kept.
fn dim(color: Hsla, factor: f32) -> Hsla {
    let rgba = color.to_rgb();
    let scale = |c: f32| (c * factor).min(1.);
    Hsla::from(Rgba {
        r: scale(rgba.r),
        g: scale(rgba.g),
        b: scale(rgba.b),
        a: rgba.a,
    })
}

/// One status circle of the node `id` for `status`: a ring in that status's
/// color, filled with it when `checked`, otherwise empty inside. Only the
/// filled one is drawn as `projects-status-{id}-{status}-filled`.
fn status_circle(id: i64, status: Status, checked: bool) -> Stateful<Div> {
    let name = status.as_str();
    let selector = format!("projects-status-{id}-{name}");
    let filled = format!("projects-status-{id}-{name}-filled");
    let color = status_color(status);
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .size(CIRCLE)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(CIRCLE)
                .rounded_full()
                .border(CIRCLE_RING)
                .border_color(color)
                .when(checked, move |dot| {
                    dot.debug_selector(move || filled.clone()).bg(color)
                }),
        )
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
    use super::{
        DropPlace, Item, ProjectsEvent, ProjectsView, Rollup, Status, Store, TOOLTIPS_BUILT,
    };
    use gpui_kit::AppContext as _;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        Entity, Modifiers, MouseButton, Point, TestAppContext, VisualTestContext, point, px,
    };
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::rc::Rc;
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

    /// A project's folder is chosen, changed and removed on the project
    /// itself; Open folder follows it, and once removed it opens nothing.
    #[gpui::test]
    fn a_projects_folder_is_chosen_changed_and_removed(cx: &mut TestAppContext) {
        let (store, [_, _, _, beta]) = seeded();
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
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.folder_chosen(beta, Some(PathBuf::from("/tmp/beta")), cx)
            })
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_folder(beta, cx)));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.folder_chosen(beta, Some(PathBuf::from("/tmp/web")), cx)
            })
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_folder(beta, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.folder_chosen(beta, None, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_folder(beta, cx)));
        cx.run_until_parked();
        assert_eq!(
            *opened.borrow(),
            [PathBuf::from("/tmp/beta"), PathBuf::from("/tmp/web")]
        );
        // Collapsed as before: linking a folder changes no row.
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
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
        let api = ids[2];
        let (view, cx) = opened(cx, store, ids);
        // Four circles on the leaf; its Not Started one is filled.
        for status in Status::all() {
            let selector: &'static str =
                Box::leak(format!("projects-status-{api}-{}", status.as_str()).into_boxed_str());
            assert!(bounds(cx, selector).is_some(), "{selector} is drawn");
        }
        assert_eq!(
            view.read_with(cx, |view, _| view.rows[2].status),
            Some(Status::NotStarted)
        );
        let second: &'static str =
            Box::leak(format!("projects-status-{api}-InProgress").into_boxed_str());
        click(cx, second);
        assert_eq!(
            view.read_with(cx, |view, _| view
                .store
                .as_ref()
                .unwrap()
                .status(api)
                .unwrap()),
            Some(Status::InProgress)
        );
        cx.update(|_, cx| view.update(cx, |view, cx| view.reload(cx)));
        assert_eq!(
            view.read_with(cx, |view, _| view.rows[2].status),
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

    /// A note with only files marks the row's chip, in its marked wrapper.
    #[gpui::test]
    fn the_notes_chip_is_marked_by_a_files_only_note(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let [alpha, backend, _, _] = ids;
        store
            .save_note(backend, "", &[], &[("steps.md".into(), b"one".to_vec())])
            .unwrap();
        let (view, cx) = opened(cx, store, ids);
        assert_eq!(marked(&view, cx), [false, true, false, false]);
        let marked: &'static str =
            Box::leak(format!("projects-notes-chip-{backend}-marked").into_boxed_str());
        assert!(
            bounds(cx, marked).is_some(),
            "the chip with a note is marked"
        );
        let plain: &'static str =
            Box::leak(format!("projects-notes-chip-{alpha}-marked").into_boxed_str());
        assert!(bounds(cx, plain).is_none(), "a row without a note isn't");
    }
    /// Opening a node's notes hands its dialog, showing the saved note, to
    /// the owner: the pane doesn't host it.
    #[gpui::test]
    fn opening_notes_hands_the_dialog_to_the_owner(cx: &mut TestAppContext) {
        let (store, ids) = seeded();
        let backend = ids[1];
        store.save_note(backend, "Kept", &[], &[]).unwrap();
        let (view, cx) = opened(cx, store, ids);
        let handed: Rc<RefCell<Vec<(i64, String)>>> = Rc::default();
        let seen = handed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ProjectsEvent, cx| {
                if let ProjectsEvent::Notes { id, view } = event {
                    let text = view.read_with(cx, |dialog, cx| dialog.text(cx));
                    seen.borrow_mut().push((*id, text));
                }
            })
            .detach();
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_notes(backend, cx)));
        cx.run_until_parked();
        // The dialog shows the saved note.
        assert_eq!(*handed.borrow(), [(backend, "Kept".to_string())]);
        // An id no row has opens nothing.
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_notes(9999, cx)));
        cx.run_until_parked();
        assert_eq!(handed.borrow().len(), 1);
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

    /// The pane over 'Project > Task > Subtask', all expanded: the ids in
    /// that order.
    fn nested(cx: &mut TestAppContext) -> (Entity<ProjectsView>, &mut VisualTestContext, [i64; 3]) {
        let store = Store::in_memory().unwrap();
        let project = store.add_project("Project", None).unwrap();
        let task = store.add_node(project, "Task").unwrap();
        let subtask = store.add_node(task, "Subtask").unwrap();
        let (view, cx) = host(cx, Some(store));
        for id in [project, task] {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        assert_eq!(rows(&view, cx), ["Project", "Task", "Subtask"]);
        (view, cx, [project, task, subtask])
    }

    /// The four circles of the node 'id' as drawn: which are filled.
    fn circles(cx: &mut VisualTestContext, id: i64) -> [bool; 4] {
        cx.run_until_parked();
        let mut out = [false; 4];
        for (slot, status) in Status::all().into_iter().enumerate() {
            let selector: &'static str = Box::leak(
                format!("projects-status-{id}-{}-filled", status.as_str()).into_boxed_str(),
            );
            out[slot] = bounds(cx, selector).is_some();
        }
        out
    }

    /// Set a status through the pane's handler, as a leaf's dot does.
    fn set(view: &Entity<ProjectsView>, cx: &mut VisualTestContext, id: i64, status: Status) {
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_status(id, status, cx)));
        cx.run_until_parked();
    }

    /// A node added to the pane's store, as the store would between reads.
    fn added(
        view: &Entity<ProjectsView>,
        cx: &mut VisualTestContext,
        parent: i64,
        name: &str,
    ) -> i64 {
        let id = view.read_with(cx, |view, _| {
            view.store.as_ref().unwrap().add_node(parent, name).unwrap()
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.reload(cx)));
        cx.run_until_parked();
        id
    }

    /// Every status the store holds, by id.
    fn stored(view: &Entity<ProjectsView>, cx: &mut VisualTestContext) -> HashMap<i64, Status> {
        view.read_with(cx, |view, _| {
            view.store.as_ref().unwrap().statuses().unwrap()
        })
    }

    fn circles_of(
        view: &Entity<ProjectsView>,
        cx: &mut VisualTestContext,
        row: usize,
    ) -> Option<[bool; 4]> {
        view.read_with(cx, |view, _| view.rows[row].rollup.map(Rollup::circles))
    }

    #[gpui::test]
    fn a_parents_circles_sum_up_its_descendants(cx: &mut TestAppContext) {
        let (view, cx, [project, task, subtask]) = nested(cx);
        let both = |cx: &mut VisualTestContext, expected: [bool; 4]| {
            assert_eq!(circles(cx, project), expected, "the project");
            assert_eq!(circles(cx, task), expected, "the task");
        };
        // Rule 1: the subtask is Not Started, like every new node.
        both(cx, [true, false, false, false]);
        assert_eq!(circles(cx, subtask), [true, false, false, false]);
        // Rule 2: only the subtask is in progress; the task itself, read-only,
        // adds no status of its own.
        set(&view, cx, subtask, Status::InProgress);
        both(cx, [false, true, false, false]);
        assert_eq!(circles(cx, subtask), [false, true, false, false]);
        // Rule 3: some descendant finished.
        set(&view, cx, subtask, Status::Finished);
        both(cx, [false, false, true, false]);
        assert_eq!(circles(cx, subtask), [false, false, true, false]);
        // Rule 4.
        set(&view, cx, subtask, Status::Cancelled);
        both(cx, [false, false, false, true]);
        assert_eq!(circles(cx, subtask), [false, false, false, true]);

        // Two subtasks, one finished and one not started: only the first
        // circle, since a leaf is still pending.
        let second = added(&view, cx, task, "Second");
        set(&view, cx, subtask, Status::Finished);
        both(cx, [true, false, false, false]);
        // All finished, seen two levels above.
        set(&view, cx, second, Status::Finished);
        both(cx, [false, false, true, false]);
        // A cancelled sibling task lights the fourth circle at its project only.
        let other = added(&view, cx, project, "Other");
        set(&view, cx, other, Status::Cancelled);
        assert_eq!(circles(cx, project), [false, false, true, true]);
        assert_eq!(circles(cx, task), [false, false, true, false]);
        // A leaf not started under one project: green and red wait for it.
        let third = added(&view, cx, task, "Third");
        assert_eq!(circles(cx, project), [true, false, false, false]);
        assert_eq!(circles(cx, task), [true, false, false, false]);
        // Deleting the cancelled one takes its circle with it.
        cx.update(|_, cx| view.update(cx, |view, cx| view.delete(other, cx)));
        assert_eq!(circles(cx, project), [true, false, false, false]);
        // Moving the finished subtask under the not-started `Third` leaves
        // `Third` a parent: every leaf is finished, two levels up.
        drop_on(&view, cx, subtask, third, DropPlace::Into);
        assert_eq!(circles(cx, project), [false, false, true, false]);
        assert_eq!(circles(cx, task), [false, false, true, false]);
        // `Second` stays a leaf with its finished radio; `Third` now sums.
        assert_eq!(circles(cx, second), [false, false, true, false]);
        assert_eq!(circles(cx, third), [false, false, true, false]);
    }

    #[gpui::test]
    fn clicking_a_parents_circles_writes_nothing(cx: &mut TestAppContext) {
        let (view, cx, [project, _, subtask]) = nested(cx);
        let before = stored(&view, cx);
        assert_eq!(before.len(), 3);
        for status in Status::all() {
            let selector: &'static str = Box::leak(
                format!("projects-status-{project}-{}", status.as_str()).into_boxed_str(),
            );
            click(cx, selector);
            assert_eq!(circles(cx, project), [true, false, false, false]);
            assert_eq!(stored(&view, cx), before, "after clicking {selector}");
        }
        assert_eq!(circles_of(&view, cx, 0), Some([true, false, false, false]));
        // The leaf's radio still sets its status, and the sum follows.
        set(&view, cx, subtask, Status::Finished);
        assert_eq!(stored(&view, cx)[&subtask], Status::Finished);
        assert_eq!(circles_of(&view, cx, 0), Some([false, false, true, false]));
    }

    #[gpui::test]
    fn a_node_added_now_shows_not_started_on_its_radio(cx: &mut TestAppContext) {
        let (view, cx, [_, task, _]) = nested(cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(Some(task), window, cx)));
        commit(&view, "New", cx);
        assert_eq!(rows(&view, cx), ["Project", "Task", "Subtask", "New"]);
        let added_id = view.read_with(cx, |view, _| view.rows[3].id().unwrap());
        assert_eq!(
            view.read_with(cx, |view, _| (view.rows[3].status, view.rows[3].rollup)),
            (Some(Status::NotStarted), None)
        );
        assert_eq!(circles(cx, added_id), [true, false, false, false]);
        assert_eq!(circles(cx, task), [true, false, false, false]);
        // A new project too: a leaf until it has children.
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(None, window, cx)));
        commit(&view, "Another", cx);
        let last = rows(&view, cx).len() - 1;
        assert_eq!(rows(&view, cx)[last], "Another");
        let project = view.read_with(cx, |view, _| view.rows[last].id().unwrap());
        assert_eq!(
            view.read_with(cx, |view, _| (
                view.rows[last].status,
                view.rows[last].rollup
            )),
            (Some(Status::NotStarted), None)
        );
        assert_eq!(circles(cx, project), [true, false, false, false]);
    }

    #[gpui::test]
    fn a_node_becomes_a_folder_once_it_has_a_child(cx: &mut TestAppContext) {
        let store = Store::in_memory().unwrap();
        let project = store.add_project("Alpha", None).unwrap();
        let task = store.add_node(project, "Task").unwrap();
        let (view, cx) = host(cx, Some(store));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(project, cx)));
        let selector = |kind: &str, id: i64| -> &'static str {
            Box::leak(format!("projects-row-icon-{kind}-{id}").into_boxed_str())
        };
        assert!(bounds(cx, selector("folder", project)).is_some());
        assert!(bounds(cx, selector("file", task)).is_some());
        assert!(bounds(cx, selector("folder", task)).is_none());
        // Adding a child turns the sheet into a folder.
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(Some(task), window, cx)));
        commit(&view, "Child", cx);
        // The project is open since before: the task's new icon is on screen.
        assert!(bounds(cx, selector("folder", task)).is_some());
        assert!(bounds(cx, selector("file", task)).is_none());
        assert_eq!(rows(&view, cx), ["Alpha", "Task", "Child"]);
    }

    #[gpui::test]
    fn the_rollup_follows_a_childs_status_change_without_a_reload(cx: &mut TestAppContext) {
        let (view, cx, [_, _, subtask]) = nested(cx);
        assert_eq!(circles_of(&view, cx, 0), Some([true, false, false, false]));
        // Read right after the handler returns, before any draw.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.set_status(subtask, Status::Cancelled, cx)
            });
            let rolled = |cx: &mut gpui_kit::App, row: usize| {
                view.read_with(cx, |view, _| view.rows[row].rollup.map(Rollup::circles))
            };
            assert_eq!(rolled(cx, 0), Some([false, false, false, true]));
            assert_eq!(rolled(cx, 1), Some([false, false, false, true]));
        });
        assert_eq!(circles(cx, subtask), [false, false, false, true]);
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
    fn a_subtree_dropped_beside_a_deep_row_shows_no_hint_and_changes_nothing(
        cx: &mut TestAppContext,
    ) {
        let store = Store::in_memory().unwrap();
        let project = store.add_project("Project", None).unwrap();
        let a = store.add_node(project, "a").unwrap();
        let a1 = store.add_node(a, "a1").unwrap();
        let _a2 = store.add_node(a1, "a2").unwrap();
        let b = store.add_node(project, "b").unwrap();
        let b1 = store.add_node(b, "b1").unwrap();
        let b2 = store.add_node(b1, "b2").unwrap();
        let (view, cx) = rooted(store, cx);
        for id in [project, a, a1, b, b1] {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        cx.run_until_parked();
        let shown = rows(&view, cx);
        assert_eq!(shown, ["Project", "a", "a1", "a2", "b", "b1", "b2"]);
        assert_eq!(depths(&view, cx), [0, 1, 2, 3, 1, 2, 3]);
        let before = tree(&view, cx);
        let mut toasts = cx.update(|window, cx| window.notifications(cx).len());
        // Beside `b2` the subtree `a` would put its `a2` at the fifth level.
        for place in [DropPlace::Before, DropPlace::After] {
            cx.update(|_, cx| view.update(cx, |view, _| view.drag_over = Some((a, b2, place))));
            assert_eq!(view.read_with(cx, |view, _| view.drop_hint(b2)), None);
            drop_on(&view, cx, a, b2, place);
            assert_eq!(rows(&view, cx), shown, "{place:?}");
            assert_eq!(depths(&view, cx), [0, 1, 2, 3, 1, 2, 3], "{place:?}");
            assert_eq!(tree(&view, cx), before, "{place:?}");
            // Like a refused `Into`, the drop says why once.
            toasts += 1;
            assert_eq!(
                cx.update(|window, cx| window.notifications(cx).len()),
                toasts
            );
        }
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

    // ── Header: example, delete all, new main task ────────────────────────

    /// The example's rows with every node expanded, in tree order.
    const EXAMPLE_ROWS: [&str; 13] = [
        "User login and register",
        "Login",
        "Validate credentials",
        "Session token",
        "Register",
        "Form validation",
        "Email confirmation",
        "User maintenance (crud)",
        "List users",
        "Create user",
        "Edit user",
        "Validate fields",
        "Delete user",
    ];

    /// Expand every node of the pane's tree that has children.
    fn expand_all(view: &Entity<ProjectsView>, cx: &mut VisualTestContext) {
        let ids: Vec<i64> = view.read_with(cx, |view, _| {
            view.tree
                .iter()
                .flat_map(|project| {
                    std::iter::once(project.id).chain(
                        project
                            .children
                            .iter()
                            .filter(|node| !node.children.is_empty())
                            .map(|node| node.id),
                    )
                })
                .collect()
        });
        for id in ids {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        cx.run_until_parked();
    }

    /// Whether the window shows a dialog.
    fn asking(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// Answer the open dialog with `key` (Enter agrees, Escape cancels) and
    /// wait out its exit.
    fn answer(cx: &mut VisualTestContext, key: &str) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(1_000));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// The pane over the seeded store, under the app's root as the app
    /// opens it: a confirmation can then ask over the window.
    fn rooted_seeded(cx: &mut TestAppContext) -> (Entity<ProjectsView>, &mut VisualTestContext) {
        let (store, _) = seeded();
        rooted(store, cx)
    }

    #[gpui::test]
    fn the_header_buttons_sit_right_aligned_in_order(cx: &mut TestAppContext) {
        let (view, cx) = rooted_seeded(cx);
        let example = bounds(cx, "projects-new-example").expect("Load example is drawn");
        let delete = bounds(cx, "projects-delete-all").expect("Delete all is drawn");
        let open = bounds(cx, "projects-open-db").expect("Open tasks db is drawn");
        let new = bounds(cx, "projects-new-project").expect("New main task is drawn");
        assert!(
            example.right() <= delete.left(),
            "{example:?} then {delete:?}"
        );
        assert!(delete.right() <= open.left(), "{delete:?} then {open:?}");
        assert!(open.right() <= new.left(), "{open:?} then {new:?}");
        // Right-aligned: the last button ends at the pane's right edge (the
        // window's: the pane fills it), after the header's inner padding.
        let edge = cx.update(|window, _| window.viewport_size().width);
        assert!(new.right() <= edge, "{new:?} inside the {edge:?} pane");
        assert!(
            edge - new.right() <= gpui_kit::px(12.),
            "{new:?} sits at the right edge of the {edge:?} pane"
        );
        drop(view);
    }

    #[gpui::test]
    fn each_header_button_builds_its_own_tooltip_text(cx: &mut TestAppContext) {
        let (_view, cx) = rooted_seeded(cx);
        let keys = [
            "projects.load_example",
            "projects.delete_all",
            "projects.open_db",
            "projects.new_project",
        ];
        let labels: Vec<String> = keys
            .iter()
            .map(|key| cx.update(|_, cx| crate::shared::language::text(cx, key)))
            .collect();
        for (i, label) in labels.iter().enumerate() {
            assert!(!label.is_empty(), "{label:?} for {}", keys[i]);
            assert!(!labels[..i].contains(label), "{label:?} twice");
        }
        assert_eq!(labels[2], "Open tasks db");
        assert_eq!(labels[3], "New main task");
    }

    #[gpui::test]
    fn delete_all_through_the_handler_empties_the_rows_and_the_store(cx: &mut TestAppContext) {
        let (view, cx) = rooted_seeded(cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.delete_all(window, cx)));
        cx.run_until_parked();
        // It asks first; nothing goes before the answer.
        assert!(asking(cx), "Delete all asks before removing everything");
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
        answer(cx, "enter");
        assert!(!asking(cx), "the dialog closed");
        assert_eq!(rows(&view, cx), Vec::<String>::new());
        assert!(view.read_with(cx, |view, _| view.tree.clone()).is_empty());
        // On an empty pane it does nothing, and doesn't ask.
        cx.update(|window, cx| view.update(cx, |view, cx| view.delete_all(window, cx)));
        cx.run_until_parked();
        assert!(!asking(cx));
        assert_eq!(rows(&view, cx), Vec::<String>::new());
    }

    #[gpui::test]
    fn cancelling_the_delete_all_confirmation_keeps_the_rows(cx: &mut TestAppContext) {
        let (view, cx) = rooted_seeded(cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.delete_all(window, cx)));
        cx.run_until_parked();
        assert!(asking(cx));
        answer(cx, "escape");
        assert!(!asking(cx), "the dialog closed");
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
        assert_eq!(view.read_with(cx, |view, _| view.tree.clone()).len(), 2);
    }

    /// A confirmed Delete all acts on the store shown when it asked: when the
    /// workspace switched meanwhile, agreeing deletes nothing of the new one.
    #[gpui::test]
    fn a_confirmation_agreed_after_a_store_change_writes_nothing(cx: &mut TestAppContext) {
        let (view, cx) = rooted_seeded(cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.delete_all(window, cx)));
        cx.run_until_parked();
        assert!(asking(cx));
        let (root, clean) = scratch("confirm-switched");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Other");
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(root.clone()), cx)));
        assert_eq!(rows(&view, cx), ["Other"]);
        answer(cx, "enter");
        assert!(!asking(cx), "the dialog closed");
        assert_eq!(rows(&view, cx), ["Other"], "the new store is untouched");
        clean();
    }

    /// A folder picked for a project links it in the store the pick started
    /// in: after a store change the pick writes nothing.
    #[gpui::test]
    fn a_folder_picked_across_a_store_change_writes_nothing(cx: &mut TestAppContext) {
        let (store, [_, _, _, beta]) = seeded();
        let (view, cx) = rooted(store, cx);
        let (root, clean) = scratch("pick-switched");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Other");
        let generation = view.read_with(cx, |view, _| view.generation());
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(root.clone()), cx)));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.folder_picked(generation, beta, Some(PathBuf::from("/tmp/beta")), cx)
            })
        });
        let other = Store::open(local).unwrap();
        assert_eq!(other.tree().unwrap()[0].folder, None, "not linked there");
        clean();
    }

    /// A drag that outlives a change of store drops nothing in the new one,
    /// whose rows may carry the dragged id.
    #[gpui::test]
    fn a_drag_across_a_store_change_moves_nothing(cx: &mut TestAppContext) {
        let (store, [one, a, b, a1, _, two, x]) = movable();
        let (view, cx) = expanded_view(cx, store, [one, a, b, a1, 0, two, x]);
        let (root, clean) = scratch("drag-switched");
        // The new workspace's database, built as the first was: same ids.
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        let other = Store::open(local.clone()).unwrap();
        let other_one = other.add_project("One", None).unwrap();
        let other_a = other.add_node(other_one, "a").unwrap();
        other.add_node(other_one, "b").unwrap();
        let other_a1 = other.add_node(other_a, "a1").unwrap();
        other.add_node(other_a1, "a2").unwrap();
        let other_two = other.add_project("Two", None).unwrap();
        other.add_node(other_two, "x").unwrap();
        drop(other);
        let pressing = MouseButton::Left;
        let on = |cx: &mut VisualTestContext, name: &str| -> Point<gpui_kit::Pixels> {
            let selector: &'static str = Box::leak(format!("projects-row-{name}").into_boxed_str());
            bounds(cx, selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"))
                .center()
        };
        let (b_row, a_row) = (on(cx, "b"), on(cx, "a"));
        cx.simulate_mouse_down(b_row, pressing, Modifiers::default());
        cx.simulate_mouse_move(
            a_row + point(px(20.), px(0.)),
            pressing,
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.has_active_drag()), "a node row drags");
        // The workspace changes under the held button.
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(root.clone()), cx)));
        cx.run_until_parked();
        for id in [other_one, other_a, other_a1, other_two] {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        cx.simulate_mouse_move(a_row, pressing, Modifiers::default());
        cx.run_until_parked();
        let before = tree(&view, cx);
        assert_eq!(rows(&view, cx), ["One", "a", "a1", "a2", "b", "Two", "x"]);
        cx.simulate_mouse_up(a_row, pressing, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(tree(&view, cx), before, "the old drag moves nothing here");
        let fresh = Store::open(local).unwrap();
        let fresh = fresh.tree().unwrap();
        assert_eq!(fresh[0].children.len(), 2, "One keeps a and b");
        clean();
    }

    /// A database picked for a workspace is opened for that one alone: when
    /// the store changed while the prompt was up, the pick changes nothing.
    #[gpui::test]
    fn a_database_picked_across_a_store_change_opens_nothing(cx: &mut TestAppContext) {
        let (store, _) = seeded();
        let (view, cx) = rooted(store, cx);
        let (first, clean_first) = scratch("pick-db-first");
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(first.clone()), cx)));
        let (root, clean) = scratch("pick-db-switched");
        let elsewhere = root.join("elsewhere.db");
        database(&elsewhere, "Other");
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_db(window, cx)));
        // Switched to another workspace before choosing.
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(root.clone()), cx)));
        cx.simulate_path_prompt_response(|_| Some(vec![elsewhere.clone()]));
        cx.run_until_parked();
        assert_eq!(
            rows(&view, cx),
            [] as [String; 0],
            "the workspace's own empty database is shown"
        );
        // The database the pane created for it is recorded; the pick is not.
        assert_eq!(
            recorded(&root),
            Some(
                root.join(gentle_core::tasks_db_path::FOLDER)
                    .join(gentle_core::tasks_db_path::LOCAL_DB)
            ),
            "nothing of the pick recorded for the workspace it didn't start in"
        );
        clean();
        clean_first();
    }

    /// With no database to save into (the shown tab works on another
    /// machine), Save says why and reports `false`: nothing is written and
    /// the dialog stays open.
    #[gpui::test]
    fn saving_without_a_database_says_why(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let view = cx.update(|cx| cx.new(|cx| ProjectsView::with_store(None, cx)));
        let (_, cx) = cx.add_window_view({
            let view = view.clone();
            move |window, cx| gpui_kit::base::Root::new(view.clone(), window, cx)
        });
        let before = cx.update(|window, cx| window.notifications(cx).len());
        let saved = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.save_notes(1, "text".into(), vec![], vec![], window, cx)
            })
        });
        assert!(!saved, "nothing to save into");
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            before + 1,
            "the failed save says why"
        );
    }

    /// Opening another database starts its list afresh: the expansion and
    /// selection of the last one don't reach its rows, even where ids match.
    #[gpui::test]
    fn another_database_opens_with_nothing_expanded_or_selected(cx: &mut TestAppContext) {
        let (first, clean_first) = scratch("open-db-fresh");
        let local = first
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        let own = Store::open(local).unwrap();
        let alpha = own.add_project("Alpha", None).unwrap();
        let backend = own.add_node(alpha, "Backend").unwrap();
        let api = own.add_node(backend, "API").unwrap();
        own.add_project("Beta", None).unwrap();
        drop(own);
        let (view, cx) = workspace_pane(&first, cx);
        for id in [alpha, backend] {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(id, cx)));
        }
        click(cx, "projects-row-API");
        assert_eq!(
            view.read_with(cx, |view, _| view.selected),
            Some(api),
            "selected first"
        );
        assert_eq!(rows(&view, cx), ["Alpha", "Backend", "API", "Beta"]);
        let (other_root, clean_other) = scratch("open-db-fresh-other");
        let other_db = other_root.join("other.db");
        std::fs::create_dir_all(&other_root).unwrap();
        let other = Store::open(other_db.clone()).unwrap();
        let one = other.add_project("One", None).unwrap();
        let a = other.add_node(one, "a").unwrap();
        other.add_node(a, "a1").unwrap();
        other.add_node(one, "b").unwrap();
        drop(other);
        pick(&view, other_db, cx);
        assert_eq!(
            rows(&view, cx),
            ["One"],
            "nothing of the old expansion and selection carries over: {:?}",
            view.read_with(cx, |view, _| (view.expanded.clone(), view.selected))
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.selected),
            None,
            "nothing stays selected across databases"
        );
        clean_other();
        clean_first();
    }

    /// When the list can't be read (the database is locked), the rows shown
    /// stay, and Load example neither loads nor asks: it says why and the
    /// list behind the lock is still there once it reads again.
    #[gpui::test]
    fn a_failed_read_keeps_the_rows_and_load_example_replaces_nothing(cx: &mut TestAppContext) {
        let (root, clean) = scratch("unread");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let (view, cx) = workspace_pane(&root, cx);
        assert_eq!(rows(&view, cx), ["Local"]);
        let lock = rusqlite::Connection::open(&local).unwrap();
        lock.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let toasts = cx.update(|window, cx| window.notifications(cx).len());
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_example(window, cx)));
        cx.run_until_parked();
        assert!(!asking(cx), "nothing is replaced on an unread list");
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            toasts + 1,
            "the failed read is said once"
        );
        drop(lock);
        cx.update(|_, cx| view.update(cx, |view, cx| view.reload(cx)));
        assert_eq!(rows(&view, cx), ["Local"], "still there");
        clean();
    }

    /// A store change drops the old list at once: when the new database's
    /// first read fails (here a name that isn't UTF-8, written by another
    /// tool), no row of the previous one stays to act on.
    #[gpui::test]
    fn a_new_store_whose_first_read_fails_shows_no_old_row(cx: &mut TestAppContext) {
        let (store, _) = seeded();
        let (view, cx) = host(cx, Some(store));
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
        let (root, clean) = scratch("reroot-unread");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Other");
        rusqlite::Connection::open(&local)
            .unwrap()
            .execute_batch("UPDATE projects SET name = X'FF'")
            .unwrap();
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(root.clone()), cx)));
        assert!(rows(&view, cx).is_empty(), "no row of the old store stays");
        clean();
    }

    /// A failed reread keeps the rows as they were drawn, their status and
    /// note markers included: nothing is rebuilt against a locked database.
    #[gpui::test]
    fn a_failed_reread_keeps_the_rows_as_drawn(cx: &mut TestAppContext) {
        let (root, clean) = scratch("reread-locked");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let store = Store::open(local.clone()).unwrap();
        let project = store.add_project("Second", None).unwrap();
        let task = store.add_node(project, "Task").unwrap();
        store.set_status(task, Status::Finished).unwrap();
        store.save_note(task, "kept", &[], &[]).unwrap();
        let (view, cx) = workspace_pane(&root, cx);
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle(project, cx)));
        assert_eq!(rows(&view, cx), ["Local", "Second", "Task"]);
        let drawn = |view: &Entity<ProjectsView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.rows
                    .iter()
                    .map(|row| (row.status, row.has_note))
                    .collect::<Vec<_>>()
            })
        };
        let before = drawn(&view, cx);
        assert_eq!(before[2], (Some(Status::Finished), true));
        let lock = rusqlite::Connection::open(&local).unwrap();
        lock.execute_batch("BEGIN EXCLUSIVE").unwrap();
        cx.update(|_, cx| view.update(cx, |view, cx| view.reload(cx)));
        assert_eq!(rows(&view, cx), ["Local", "Second", "Task"]);
        assert_eq!(drawn(&view, cx), before, "drawn as before the failure");
        drop(lock);
        clean();
    }

    #[gpui::test]
    fn load_example_fills_the_rows_with_the_example_tree(cx: &mut TestAppContext) {
        let (view, cx) = rooted_seeded(cx);
        // With content: it asks, and cancelling keeps the list.
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_example(window, cx)));
        cx.run_until_parked();
        assert!(asking(cx), "Load example asks before replacing everything");
        answer(cx, "escape");
        assert_eq!(rows(&view, cx), ["Alpha", "Beta"]);
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_example(window, cx)));
        cx.run_until_parked();
        assert!(asking(cx));
        answer(cx, "enter");
        assert!(!asking(cx));
        assert_eq!(
            rows(&view, cx),
            ["User login and register", "User maintenance (crud)"]
        );
        expand_all(&view, cx);
        assert_eq!(rows(&view, cx), EXAMPLE_ROWS);
        // Loading again on the filled pane gives the same rows, no duplicates.
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_example(window, cx)));
        cx.run_until_parked();
        assert!(asking(cx));
        answer(cx, "enter");
        assert_eq!(
            rows(&view, cx),
            ["User login and register", "User maintenance (crud)"]
        );
        expand_all(&view, cx);
        assert_eq!(rows(&view, cx), EXAMPLE_ROWS);
        // An empty pane loads without asking.
        cx.update(|_, cx| view.update(cx, |view, cx| view.delete_all_now(cx)));
        cx.run_until_parked();
        assert!(rows(&view, cx).is_empty());
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_example(window, cx)));
        cx.run_until_parked();
        assert!(!asking(cx));
        assert_eq!(
            rows(&view, cx),
            ["User login and register", "User maintenance (crud)"]
        );
    }

    // ── Per workspace ─────────────────────────────────────────────────────

    /// A fresh folder under the OS temp directory, removed with `clean`.
    fn scratch(tag: &str) -> (PathBuf, impl FnOnce()) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gs-projects-pane-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let gone = dir.clone();
        (dir, move || {
            let _ = std::fs::remove_dir_all(gone);
        })
    }

    /// The pane built for the workspace `root`, under the app's root as
    /// `ensure_sidebar_projects` builds it.
    fn workspace_pane<'a>(
        root: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ProjectsView>, &'a mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let view = cx.update(|cx| cx.new(|cx| ProjectsView::new(Some(root.to_path_buf()), cx)));
        let (_, cx) = cx.add_window_view({
            let view = view.clone();
            move |window, cx| gpui_kit::base::Root::new(view.clone(), window, cx)
        });
        (view, cx)
    }

    /// A database recorded for the workspace but kept elsewhere is told to
    /// the owner when the pane opens it; the workspace's own, recorded
    /// or not, and a workspace without one are not.
    #[gpui::test]
    fn a_recorded_database_of_another_folder_is_announced(cx: &mut TestAppContext) {
        let (root, clean) = scratch("announced");
        let elsewhere = root.join("elsewhere").join("project-tasks.db");
        database(&elsewhere, "Other");
        database(&super::store::local_db(&root), "Local");
        let announced = Rc::new(std::cell::RefCell::new(Vec::new()));
        // As the owner mounts it: told before the pane is drawn, so a tell
        // of its first opening reaches who listens.
        let open =
            |root: &std::path::Path, cx: &mut TestAppContext| mounted(root, cx, &announced).0;

        // Its own database, recorded or not: nothing to tell.
        open(&root, cx);
        super::store::record(&root, &super::store::local_db(&root)).unwrap();
        open(&root, cx);
        assert!(announced.borrow().is_empty(), "the workspace's own");

        // Recorded elsewhere: told once per opening.
        super::store::record(&root, &elsewhere).unwrap();
        let view = open(&root, cx);
        assert_eq!(*announced.borrow(), vec![elsewhere.clone()]);
        drop(view);

        // Another copy of the project, a repository of one remote: its
        // database is the project's own, not told.
        announced.borrow_mut().clear();
        let (mine, copy) = (root.join("mine"), root.join("copy"));
        for (dir, remote) in [
            (&mine, "git@github.com:gentle/app.git"),
            (&copy, "https://github.com/Gentle/app"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
            git(dir, &["init", "-q"]);
            git(dir, &["remote", "add", "origin", remote]);
        }
        let copy_db = super::store::local_db(&copy);
        database(&copy_db, "Copy");
        super::store::record(&mine, &copy_db).unwrap();
        let view = open(&mine, cx);
        assert!(
            announced.borrow().is_empty(),
            "another copy of the project: {announced:?}"
        );
        drop(view);

        // Another remote, the same folder name would make: another project.
        git(
            &copy,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/Gentle/other",
            ],
        );
        announced.borrow_mut().clear();
        let _ = open(&mine, cx);
        assert_eq!(*announced.borrow(), vec![copy_db], "another project");
        clean();
    }

    /// Closing the database leaves none open, nor a blank one: the pane says
    /// so with a way to open another, and a change asked of it lands nowhere.
    #[gpui::test]
    fn closing_the_database_leaves_none_open(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let view =
            cx.update(|cx| cx.new(|cx| ProjectsView::with_store(Store::in_memory().ok(), cx)));
        let (_, cx) = cx.add_window_view({
            let view = view.clone();
            move |window, cx| gpui_kit::base::Root::new(view.clone(), window, cx)
        });
        assert!(bounds(cx, "projects-no-database").is_none());
        assert!(bounds(cx, "projects-open-database").is_none());
        cx.update(|_, cx| view.update(cx, |view, cx| view.close_database(cx)));
        cx.run_until_parked();
        assert!(
            bounds(cx, "projects-no-database").is_some(),
            "no database is open, and it isn't blank"
        );
        assert!(
            bounds(cx, "projects-unavailable").is_none(),
            "closed on purpose isn't unavailable"
        );
        assert!(
            bounds(cx, "projects-database-path").is_none(),
            "no path to show"
        );
        let saved = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let saved = view.save_notes(1, "note".into(), vec![], vec![], window, cx);
                view.load_example(window, cx);
                view.toggle(1, cx);
                saved
            })
        });
        assert!(!saved, "a note is saved nowhere");
        assert_eq!(rows(&view, cx), [] as [String; 0], "nothing lands");
        assert!(
            bounds(cx, "projects-no-database").is_some(),
            "and it stays closed"
        );
    }

    /// The footer shows the whole path of the open database: a long one
    /// wraps, the footer growing to hold it, as the Files panel's does for
    /// its branch.
    #[gpui::test]
    fn the_footer_shows_the_whole_path_of_the_open_database(cx: &mut TestAppContext) {
        let (base, clean) = scratch("footer");
        let mut deep = base.clone();
        // Deep enough to wrap the footer, and under Windows' limit of 260
        // characters for the whole database path.
        for _ in 0..4 {
            deep = deep.join("a-folder-with-a-long-name-0000000000");
        }
        database(&super::store::local_db(&deep), "Deep");
        let (view, cx) = workspace_pane(&deep, cx);
        let footer = bounds(cx, "projects-database-path").expect("the footer is drawn");
        let shown = deep.display().to_string();
        // The icon sits in a box one text line high, on the first line.
        let icon = bounds(cx, "projects-database-path-icon").expect("the icon is drawn");
        // ...centered on the first line of the text.
        let text = bounds(cx, "projects-database-path-text").expect("the path is drawn");
        // The letters sit below the middle of their line box (a descender
        // takes the bottom of it): the icon follows them, 2 px down.
        assert_eq!(icon.size.height, px(16.), "one line of text");
        assert_eq!(
            icon.origin.y,
            text.origin.y + px(2.),
            "the icon {icon:?} centered on the letters of the text {text:?}"
        );
        assert!(
            footer.size.height > px(28.),
            "a path of {} characters wraps: {footer:?}",
            shown.chars().count()
        );
        assert!(
            footer.origin.y + footer.size.height <= cx.update(|window, _| window.bounds().bottom()),
            "and it stays inside the window: {footer:?}"
        );
        cx.update(|_, cx| view.update(cx, |view, cx| view.close_database(cx)));
        cx.run_until_parked();
        assert!(bounds(cx, "projects-database-path").is_none());
        clean();
    }

    /// A workspace's database, created by the pane, is recorded at
    /// once as the last known one.
    #[gpui::test]
    fn a_database_the_pane_creates_is_recorded(cx: &mut TestAppContext) {
        let (root, clean) = scratch("created");
        let _ = workspace_pane(&root, cx);
        assert_eq!(
            recorded(&root),
            Some(super::store::local_db(&root)),
            "created and recorded"
        );
        clean();
    }
    /// The footer's path is the database in use: a pick with
    /// Open tasks db replaces the one the pane opened with, and reopens a
    /// closed pane.
    #[gpui::test]
    fn the_path_in_use_follows_a_database_picked_by_hand(cx: &mut TestAppContext) {
        let (root, clean) = scratch("in-use");
        database(&super::store::local_db(&root), "Local");
        let (view, cx) = workspace_pane(&root, cx);
        let in_use = |view: &Entity<ProjectsView>, cx: &VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.database_path().map(|path| path.to_path_buf())
            })
        };
        assert_eq!(in_use(&view, cx), Some(super::store::local_db(&root)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.close_database(cx)));
        assert_eq!(in_use(&view, cx), None, "closed");
        let copy = root.join("copies").join(root.file_name().unwrap());
        let picked = copy
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&picked, "Other");
        pick(&view, picked.clone(), cx);
        assert_eq!(
            in_use(&view, cx),
            Some(picked),
            "the path in use is the one picked"
        );
        assert!(bounds(cx, "projects-database-path").is_some());
        assert!(bounds(cx, "projects-no-database").is_none());
        clean();
    }

    /// Run `git` in `dir`, failing the test when it fails.
    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A pane mounted as the owner mounts it ("ProjectsView::new" over `root`,
    /// listened to before its first draw), with what it tells about
    /// another project's databases collected in `seen`.
    fn mounted<'a>(
        root: &std::path::Path,
        cx: &'a mut TestAppContext,
        seen: &Rc<std::cell::RefCell<Vec<PathBuf>>>,
    ) -> (Entity<ProjectsView>, &'a mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let view = cx.update(|cx| {
            let view = cx.new(|cx| ProjectsView::new(Some(root.to_path_buf()), cx));
            let seen = seen.clone();
            cx.subscribe(&view, move |_, event: &ProjectsEvent, _| {
                if let ProjectsEvent::AnotherDatabase(path) = event {
                    seen.borrow_mut().push(path.clone());
                }
            })
            .detach();
            view
        });
        let (_, cx) = cx.add_window_view({
            let view = view.clone();
            move |window, cx| gpui_kit::base::Root::new(view.clone(), window, cx)
        });
        // The tell goes out when the pane is drawn.
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// A database picked by hand that is another project's is told, as a
    /// recorded one is on start-up, once; one of this project isn't.
    #[gpui::test]
    fn a_database_of_another_project_picked_by_hand_is_announced(cx: &mut TestAppContext) {
        let (root, clean) = scratch("picked-another");
        let announced = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (view, cx) = mounted(&root, cx, &announced);
        let local = |folder: &std::path::Path| {
            folder
                .join(gentle_core::tasks_db_path::FOLDER)
                .join(gentle_core::tasks_db_path::LOCAL_DB)
        };

        let copy = root.join("copies").join(root.file_name().unwrap());
        database(&local(&copy), "Copy");
        pick(&view, local(&copy), cx);
        assert!(
            announced.borrow().is_empty(),
            "this project's: {announced:?}"
        );

        let elsewhere = local(&root.join("elsewhere"));
        database(&elsewhere, "Elsewhere");
        pick(&view, elsewhere.clone(), cx);
        assert_eq!(
            *announced.borrow(),
            vec![elsewhere.clone()],
            "another project's"
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(*announced.borrow(), vec![elsewhere], "told once");
        clean();
    }

    /// A database with one main task, `name`.
    fn database(path: &std::path::Path, name: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let store = Store::open(path.to_path_buf()).unwrap();
        store.add_project(name, None).unwrap();
    }

    /// The path the workspace's `tasks-db-path.json` records.
    fn recorded(root: &std::path::Path) -> Option<PathBuf> {
        let text = std::fs::read_to_string(
            root.join(gentle_core::tasks_db_path::FOLDER)
                .join(gentle_core::tasks_db_path::FILE),
        )
        .unwrap();
        gentle_core::tasks_db_path::parse(&text).unwrap()
    }

    /// Choose `path` in the prompt "Open project tasks db" asks.
    fn pick(view: &Entity<ProjectsView>, path: PathBuf, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_db(window, cx)));
        cx.simulate_path_prompt_response(|_| Some(vec![path]));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_picked_database_opens_and_its_path_is_recorded(cx: &mut TestAppContext) {
        let (root, clean) = scratch("picked");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let picked = root.join("elsewhere").join("project-tasks.db");
        database(&picked, "Other");
        let (view, cx) = workspace_pane(&root, cx);
        assert_eq!(rows(&view, cx), ["Local"]);
        pick(&view, picked.clone(), cx);
        assert_eq!(rows(&view, cx), ["Other"]);
        assert_eq!(recorded(&root), Some(picked));
        // A new pane over that workspace shows the picked list, the recorded
        // path, even once the local database is gone.
        std::fs::remove_file(&local).unwrap();
        let (reopened, cx) = workspace_pane(&root, cx);
        assert_eq!(rows(&reopened, cx), ["Other"]);
        clean();
    }
    /// The pick wins from then on: with the local database still there, a
    /// re-resolve (the same pane rerooted on that workspace) and a new pane
    /// over it both show the picked database.
    #[gpui::test]
    fn a_picked_database_is_the_one_the_workspace_opens_next_time(cx: &mut TestAppContext) {
        let (root, clean) = scratch("picked-again");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let picked = root.join("elsewhere").join("project-tasks.db");
        database(&picked, "Other");
        let (view, cx) = workspace_pane(&root, cx);
        assert_eq!(rows(&view, cx), ["Local"]);
        pick(&view, picked, cx);
        assert_eq!(rows(&view, cx), ["Other"]);
        let same = root.clone();
        cx.update(|_, cx| view.update(cx, |view, cx| view.reroot(Some(same), cx)));
        assert_eq!(rows(&view, cx), ["Other"], "the same pane, resolved again");
        let (reopened, cx) = workspace_pane(&root, cx);
        assert_eq!(
            rows(&reopened, cx),
            ["Other"],
            "a new pane over the workspace"
        );
        assert!(
            local.exists(),
            "the local database is still there, not shown"
        );
        clean();
    }

    #[gpui::test]
    fn a_picked_database_without_data_says_so(cx: &mut TestAppContext) {
        let (root, clean) = scratch("picked-empty");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let picked = root.join("elsewhere").join("project-tasks.db");
        std::fs::create_dir_all(picked.parent().unwrap()).unwrap();
        Store::open(picked.clone()).unwrap();
        let (view, cx) = workspace_pane(&root, cx);
        pick(&view, picked, cx);
        // Nothing of the previous list stays, and the pane says why it's empty.
        assert!(rows(&view, cx).is_empty());
        assert!(bounds(cx, "projects-empty-picked").is_some());
        assert!(bounds(cx, "projects-empty").is_none());
        clean();
    }

    #[gpui::test]
    fn a_picked_file_that_is_not_a_database_changes_nothing(cx: &mut TestAppContext) {
        let (root, clean) = scratch("garbage");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let record = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::FILE);
        std::fs::write(&record, gentle_core::tasks_db_path::to_text(&local)).unwrap();
        let garbage = root.join("not-a-db.db");
        std::fs::write(&garbage, b"not a database at all").unwrap();
        let (view, cx) = workspace_pane(&root, cx);
        let toasts = cx.update(|window, cx| window.notifications(cx).len());
        pick(&view, garbage, cx);
        assert_eq!(rows(&view, cx), ["Local"]);
        assert_eq!(recorded(&root), Some(local));
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            toasts + 1,
            "the failure is said once"
        );
        clean();
    }

    /// A pick that fails to open changes no file: the previous record, the
    /// local database, the picked file and the folder's listing all stay,
    /// and the list stays (S4).
    #[gpui::test]
    fn a_pick_that_fails_to_open_changes_no_file(cx: &mut TestAppContext) {
        let (root, clean) = scratch("pick-fails");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let record = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::FILE);
        std::fs::write(&record, gentle_core::tasks_db_path::to_text(&local)).unwrap();
        let listing = |dir: &std::path::Path| -> Vec<(std::ffi::OsString, Vec<u8>)> {
            let mut files: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    let bytes = std::fs::read(entry.path()).unwrap();
                    (entry.file_name(), bytes)
                })
                .collect();
            files.sort();
            files
        };
        let garbage = root.join("not-a-db.db");
        std::fs::write(&garbage, b"not a database at all").unwrap();
        let (view, cx) = workspace_pane(&root, cx);
        let before = listing(&root.join(gentle_core::tasks_db_path::FOLDER));
        pick(&view, garbage.clone(), cx);
        assert_eq!(rows(&view, cx), ["Local"]);
        assert_eq!(recorded(&root), Some(local));
        assert_eq!(
            listing(&root.join(gentle_core::tasks_db_path::FOLDER)),
            before,
            "the folder's files are as they were"
        );
        assert_eq!(
            std::fs::read(&garbage).unwrap(),
            b"not a database at all",
            "the picked file is as it was"
        );
        clean();
    }

    /// A pick of another program's SQLite file (version 0, its own table)
    /// is refused without writing into it: no table of ours is added, its
    /// schema version stays, and the list and the record stay.
    #[gpui::test]
    fn a_pick_of_another_programs_database_writes_nothing_into_it(cx: &mut TestAppContext) {
        let (root, clean) = scratch("pick-foreign");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        database(&local, "Local");
        let record = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::FILE);
        std::fs::write(&record, gentle_core::tasks_db_path::to_text(&local)).unwrap();
        let theirs = root.join("theirs.db");
        drop(rusqlite::Connection::open(&theirs).unwrap());
        let schema = |path: &std::path::Path| -> (i64, Vec<String>) {
            let conn = rusqlite::Connection::open(path).unwrap();
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .unwrap();
            let tables = stmt
                .query_map([], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            (version, tables)
        };
        let (view, cx) = workspace_pane(&root, cx);
        let toasts = cx.update(|window, cx| window.notifications(cx).len());
        pick(&view, theirs.clone(), cx);
        assert_eq!(rows(&view, cx), ["Local"]);
        assert_eq!(recorded(&root), Some(local));
        assert_eq!(schema(&theirs), (0, Vec::<String>::new()), "not migrated");
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            toasts + 1,
            "the refusal is said once"
        );
        clean();
    }

    #[gpui::test]
    fn a_workspace_without_a_database_gets_an_empty_one_at_once(cx: &mut TestAppContext) {
        let (root, clean) = scratch("blank");
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        let (view, cx) = workspace_pane(&root, cx);
        assert!(rows(&view, cx).is_empty());
        assert!(bounds(cx, "projects-unavailable").is_none());
        assert!(
            matches!(Store::open_existing(&local), Ok(Some(_))),
            "the empty local database is created at once"
        );
        let created = Store::open(local.clone()).unwrap().tree().unwrap();
        assert!(created.is_empty(), "and it holds nothing");
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_new(None, window, cx)));
        assert_eq!(rows(&view, cx), ["<draft>"]);
        commit(&view, "First", cx);
        assert_eq!(rows(&view, cx), ["First"]);
        // The change landed in that same file: a pane built over the root
        // again reads it.
        let (reopened, cx) = workspace_pane(&root, cx);
        assert_eq!(rows(&reopened, cx), ["First"]);
        clean();
    }
}
