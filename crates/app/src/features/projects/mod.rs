//! The Projects sidebar pane: several projects, each linked to a folder,
//! with nested nodes up to four levels, kept in SQLite ([`Store`]). Its rows
//! follow the Files tree's: chevron, indentation, icon, truncated label,
//! hover and selection, and an inline name field for adding and renaming.

mod store;
pub use store::Store;

use std::collections::HashSet;
use std::path::PathBuf;

use gentle_core::projects::{self, Project};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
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
}

impl Row {
    fn id(&self) -> Option<i64> {
        match &self.item {
            Item::Node(node) => Some(node.id),
            Item::Draft { .. } => None,
        }
    }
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
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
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
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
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
            });
            if new == Some(Some(id)) {
                pending = Some(depth + 1);
            }
        }
        if let Some(at) = pending {
            rows.push(draft(at, false));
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
        let shell = row_shell(element_id, row.depth, selected || renaming)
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
            .child(header)
            .child(self.render_tree(cx))
            .into_any_element()
    }
}

/// The frame every tree row shares: the Files tree's height, indent, hover
/// and selection.
fn row_shell(id: SharedString, depth: usize, highlighted: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(rems(ROW_HEIGHT / 16.))
        .w_full()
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
    use super::{Item, ProjectsEvent, ProjectsView, Store};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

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
                let ProjectsEvent::OpenFolder(path) = event;
                seen.borrow_mut().push(path.clone());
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
                let ProjectsEvent::OpenFolder(path) = event;
                seen.borrow_mut().push(path.clone());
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
}
