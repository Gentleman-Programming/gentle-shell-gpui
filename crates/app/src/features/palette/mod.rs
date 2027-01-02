//! The switcher (⌘K), after Tern's: one search field over segmented
//! categories — the app's screens and pane commands plus every Gentle Shell
//! slash command the backend reports, the window's workspaces (switch,
//! rename, delete, create), files under the workspace root and git branches.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use gentle_core::command_key;
use gentle_core::commands::Screen;
use gentle_core::fuzzy::{FileEntry, Needle};

use crate::features::workspaces::{LayoutPreset, TabLayout, WorkspaceId};
use crate::shared::language;

mod commands;
mod keyboard;
mod rows;
mod sources;
#[cfg(test)]
mod tests;
mod view;

use commands::{card_rows, command_row, screen_rows};
pub use sources::switch_branch;
pub(crate) use sources::walk_files;
use sources::{Branch, list_branches};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Providers,
    Profiles,
    Sessions,
    Usage,
    Memory,
    Docs,
    History,
    Devices,
    Settings,
    /// Configuration → Remote access, where machines are added.
    AddMachine,
    /// Create (if missing) and open the user's `keymap.json`.
    OpenKeymap,
    /// Re-read `keymap.json` and rebind every shortcut.
    ReloadKeymap,
    /// The onboarding screen: dependency checks and installs.
    Setup,
    /// The first-run welcome screen, from its intro.
    Welcome,
    /// Put the `gsd` command on the user's PATH.
    InstallGsd,
    #[cfg(target_os = "linux")]
    DesktopEntry {
        install: bool,
    },
    /// The folder explorer: pick a folder and open Gentle Shell there.
    OpenExplorer,
    Agents,
    /// A new tab with an agent pane.
    NewTab,
    NewTerminalTab,
    NewCanvasTab,
    /// A new pane of the focused kind, tiled Hyprland-style.
    TilePane,
    SplitRight,
    SplitDown,
    SplitLeft,
    SplitUp,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    TogglePaneMode,
    /// Split the focused pane with an agent / terminal beside it.
    NewAgentPane,
    NewTerminalPane,
    /// The focused pane leaves its tab for a new one right after it.
    MoveToNewTab,
    /// Every pane of the shown tab in a tab of its own.
    UnsplitTab,
    ClosePane,
    ReopenClosed,
    /// Resume the newest saved session of the shown workspace not already open.
    ContinueLastSession,
    ToggleSidebar,
    /// Compact the vertical tab sidebar to its icon rail, or expand it.
    ToggleCompactSidebar,
    /// Show or hide the vertical tab sidebar.
    ToggleTabsSidebar,
    /// Move through the tab sidebar from the keyboard.
    BrowseTabs,
    /// Go back to the Command center.
    CommandCenter,
    OpenFiles,
    OpenGit,
    SetLayoutPreset(LayoutPreset),
    /// Focus the active pane's composer (⌘L / Ctrl+Shift+L).
    FocusComposer,
    /// Show the Files sidebar and focus the file tree (⌘⇧B / Ctrl+Shift+B).
    FocusFiles,
    /// Show the Files sidebar and focus the changes list (⌘⇧G / Ctrl+Shift+G).
    FocusChanges,
    /// Switch to the next / previous tab in this workspace.
    NextTab,
    PrevTab,
    /// Switch to the next / previous workspace in sidebar order.
    NextWorkspace,
    PrevWorkspace,
    /// Switch to the next / previous agent tab in this workspace.
    NextAgent,
    PrevAgent,
    /// Move focus to the next / previous pane in this tab.
    FocusNextPane,
    FocusPrevPane,
    /// Switch to tab N (9 = the last tab).
    ActivateTab(usize),
    SetTabLayout(TabLayout),
    /// Send `/name` as a prompt in the active agent pane.
    Command(String),
    /// A Gentle Shell command whose UI is terminal-only, opened natively.
    Screen(Screen),
    SwitchWorkspace(usize),
    /// Show the tab with this id, in whichever workspace it is.
    GoToTab(usize),
    /// Rename the workspace with this id: its index may change while the
    /// palette is open.
    RenameWorkspace {
        id: WorkspaceId,
        name: String,
    },
    DeleteWorkspace(usize),
    /// A new workspace named `name`, rooted at the folder its create row
    /// shows — the focused pane's folder when the switcher opened, kept
    /// by the row through a current-workspace change behind the switcher
    /// (deleting the current one switches to another), so the row never
    /// names one folder while Enter creates in another. One in another
    /// folder comes from the explorer ([`Self::OpenExplorer`]).
    CreateWorkspace {
        name: String,
        root: PathBuf,
    },
    /// Show the workspace at a recent folder, creating it when there is none.
    OpenFolder(PathBuf),
    /// Remove a folder from the recent folders; the palette stays open.
    ForgetFolder(PathBuf),
    /// Select the machine whose key it is, as its row in the sidebar's
    /// Machines does: ⌘O browses its folders.
    SelectMachine(String),
    /// Show the tab following a machine's session, or open one: another
    /// machine's, or one of this machine's that no tab holds.
    OpenRemoteSession(crate::features::remote::SessionRef),
    /// Pick a folder on the machine whose key it is to start a session in.
    NewRemoteSession(String),
    OpenFile(PathBuf),
    /// Asks for confirmation before running `git switch`.
    SwitchBranch(String),
    /// An agent tab in the worktree a branch is checked out in.
    OpenWorktree(PathBuf),
    /// Maximize, restore, hide or close the browser card that had the keyboard
    /// (the workspace's id for it).
    BrowserCard {
        stage: u64,
        command: CardCommand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardCommand {
    Maximize,
    Restore,
    Hide,
    Close,
}

/// The browser card that had the keyboard when the switcher opened (on the
/// card or in its page), for its commands.
pub struct BrowserCard {
    /// The workspace's id for it.
    pub stage: u64,
    pub title: String,
    pub maximized: bool,
    /// In the window's right column, where cards don't maximize.
    pub docked: bool,
}

pub enum PaletteEvent {
    Run(PaletteAction),
    /// The inline rename closed, committed or not: the workspaces may have
    /// changed behind it, so the list wants them as they are now.
    RenameClosed,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    All,
    Commands,
    Workspaces,
    Tabs,
    Files,
    Branches,
}

const CATEGORIES: [Category; 6] = [
    Category::All,
    Category::Commands,
    Category::Workspaces,
    Category::Tabs,
    Category::Files,
    Category::Branches,
];

impl Category {
    /// Its chip in the category row.
    fn label(self, cx: &App) -> String {
        language::text(
            cx,
            match self {
                Category::All => "palette.category.all",
                Category::Commands => "palette.category.commands",
                Category::Workspaces => "palette.category.workspaces",
                Category::Tabs => "palette.category.tabs",
                Category::Files => "palette.category.files",
                Category::Branches => "palette.category.branches",
            },
        )
    }

    /// The search field's prompt while this category is shown.
    fn placeholder(self, cx: &App) -> String {
        language::text(
            cx,
            match self {
                Category::All => "palette.placeholder.all",
                Category::Commands => "palette.placeholder.commands",
                Category::Workspaces => "palette.placeholder.workspaces",
                Category::Tabs => "palette.placeholder.tabs",
                Category::Files => "palette.placeholder.files",
                Category::Branches => "palette.placeholder.branches",
            },
        )
    }
}

/// A workspace as the switcher lists it.
#[derive(Clone, Debug)]
pub struct WorkspaceRow {
    /// The workspace's stable identity: what a row is matched by across
    /// refreshes — a name changes (a rename) and can repeat (a hand-edited
    /// `workspaces.json`), an index shifts (a deletion behind the
    /// switcher), the id never does.
    pub id: WorkspaceId,
    /// Index in the window's workspace list.
    pub index: usize,
    pub name: String,
    pub tabs: usize,
    pub current: bool,
    pub activity: Activity,
}

/// What a workspace's agents are doing: how many work, how many wait on
/// you (an agent that waits isn't counted as working), and how many finished
/// a run nobody has seen yet (issue #586).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub working: usize,
    pub needs_you: usize,
    pub done: usize,
}

/// A tab of any workspace as the palette lists it.
#[derive(Clone, Debug)]
pub struct TabRow {
    /// The tab's id: its index may change while the palette is open.
    pub id: usize,
    pub title: String,
    pub workspace: String,
    pub icon: IconName,
    /// The tab on screen.
    pub current: bool,
    /// Instead of a tab, one of this machine's sessions no tab holds,
    /// listed under `workspace`: choosing it opens a tab attached to it.
    pub detached: Option<crate::features::remote::SessionRef>,
}

pub struct PaletteInput {
    pub tabs: Vec<TabRow>,
    /// Slash commands of the active agent pane.
    pub commands: Vec<gentle_core::commands::SlashCommand>,
    pub workspaces: Vec<WorkspaceRow>,
    /// Folders recently opened or closed as workspaces, most recent first,
    /// without those open now: listed once checked on disk.
    pub recent: Task<Vec<PathBuf>>,
    /// The current workspace's root, for files and branches.
    pub root: PathBuf,
    /// The folder the create row names and creates in: the focused
    /// pane's folder (`active_cwd`) when the switcher opened, kept
    /// through a current-workspace change behind the switcher (deleting
    /// the current one switches to another), so the row never names one
    /// folder while Enter creates in another.
    pub create_root: PathBuf,
    pub category: Category,
    /// Current window tab placement; determines the available view command.
    pub tab_layout: TabLayout,
    /// The browser card with the keyboard: its commands come first.
    pub browser_card: Option<BrowserCard>,
}

#[derive(Clone)]
struct Row {
    icon: IconName,
    title: String,
    meta: String,
    detail: String,
    group: String,
    action: PaletteAction,
    /// A command the backend lists but can't run yet: shown, never run.
    pending: bool,
    /// The workspace's id: its row gets rename/delete buttons.
    workspace: Option<WorkspaceId>,
    current: bool,
}

/// The inline rename of a workspace.
struct Renaming {
    /// The workspace's id: a deletion behind the switcher may compact the
    /// indices before the edit commits.
    id: WorkspaceId,
    /// The name the field opened with.
    from: String,
    input: Entity<InputState>,
}

enum Line {
    Header(String),
    Row(usize),
}

/// What the highlight sits on, to follow it across a rebuild
/// ([`PaletteView::restore_picked`]): the workspace's id on a workspace
/// row, or the row's action and which of the rows sharing that action
/// it is on any other — actions repeat (the app lists two rows that run
/// `NewTab`, and `/gentle:mode` and `/gentle:yolo` both open the
/// permission screen), so the action alone would throw the highlight
/// back to the first twin on every refresh.
enum Picked {
    Workspace(WorkspaceId),
    Action(PaletteAction, usize),
}

pub(crate) const MAX_FILES: usize = 20_000;

pub struct PaletteView {
    tabs: Vec<TabRow>,
    query: Entity<InputState>,
    category: Category,
    selected: usize,
    commands: Vec<Row>,
    workspaces: Vec<WorkspaceRow>,
    recent: Vec<PathBuf>,
    root: PathBuf,
    /// The folder the create row names and creates in, captured from the
    /// focused pane's folder when the switcher opened
    /// ([`PaletteInput::create_root`]).
    create_root: PathBuf,
    files: Option<Vec<FileEntry>>,
    branches: Option<Vec<Branch>>,
    renaming: Option<Renaming>,
    /// The field of an inline rename cancelled where no Window was at hand:
    /// if it still has the keyboard at the next render, the search field
    /// takes it ([`Self::refocus`]).
    refocus_pending: Option<FocusHandle>,
    /// The query as last matched.
    needle: Needle,
    /// Matched rows and their display lines, recomputed by
    /// [`Self::refresh_rows`] when the query, category or sources change.
    rows: Vec<Row>,
    lines: Vec<Line>,
    scroll: ScrollHandle,
    /// The workspace switcher's keys, one cap each, for the footer.
    switch_keys: Vec<SharedString>,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<PaletteEvent> for PaletteView {}

impl PaletteView {
    pub fn new(input: PaletteInput, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(input.category.placeholder(cx)));
        query.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.selected = 0;
                this.scroll.scroll_to_item(0);
                this.refresh_rows(cx);
                cx.notify();
            }
        });
        let mut commands = input
            .browser_card
            .map(|card| card_rows(card, cx))
            .unwrap_or_default();
        commands.extend(screen_rows(input.tab_layout, cx));
        commands.extend(
            input
                .commands
                .into_iter()
                .filter_map(|command| command_row(command, cx)),
        );

        let root = input.root.clone();
        let files = cx.spawn(async move |this, cx| {
            let files = cx
                .background_executor()
                .spawn(async move {
                    walk_files(&root, MAX_FILES)
                        .into_iter()
                        .map(FileEntry::new)
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.files = Some(files);
                this.refresh_rows(cx);
                cx.notify();
            });
        });
        let root = input.root.clone();
        let branches = cx.spawn(async move |this, cx| {
            let branches = cx
                .background_executor()
                .spawn(async move { list_branches(&root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.branches = Some(branches);
                this.refresh_rows(cx);
                cx.notify();
            });
        });

        let recent = cx.spawn(async move |this, cx| {
            let recent = input.recent.await;
            let _ = this.update(cx, |this, cx| {
                this.recent = recent;
                this.refresh_rows(cx);
                cx.notify();
            });
        });

        let mut this = Self {
            tabs: input.tabs,
            query,
            category: input.category,
            selected: 0,
            commands,
            workspaces: input.workspaces,
            recent: Vec::new(),
            root: input.root,
            create_root: input.create_root,
            files: None,
            branches: None,
            renaming: None,
            refocus_pending: None,
            needle: Needle::default(),
            rows: Vec::new(),
            lines: Vec::new(),
            scroll: ScrollHandle::new(),
            switch_keys: switch_keys(cx),
            _subscriptions: vec![subscription],
            _tasks: vec![files, branches, recent],
        };
        this.refresh_rows(cx);
        this
    }

    /// Run a row's action. A branch's worktree whose folder is gone (its
    /// row says so) opens no agent tab.
    fn run(action: &PaletteAction, pending: bool, cx: &mut Context<Self>) {
        if pending {
            return;
        }
        if let PaletteAction::OpenWorktree(folder) = action
            && !folder.exists()
        {
            return;
        }
        cx.emit(PaletteEvent::Run(action.clone()));
    }

    /// The recent folders listed now, in order.
    #[cfg(test)]
    pub(crate) fn listed_folders(&self) -> Vec<PathBuf> {
        let actions = self.rows.iter().map(|row| &row.action);
        actions
            .filter_map(|action| match action {
                PaletteAction::OpenFolder(folder) => Some(folder.clone()),
                _ => None,
            })
            .collect()
    }

    /// The names of the workspaces listed now, in order.
    #[cfg(test)]
    pub(crate) fn listed_workspaces(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|row| row.workspace.is_some())
            .map(|row| row.title.clone())
            .collect()
    }

    pub fn category(&self) -> Category {
        self.category
    }

    pub fn set_category(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.category = category;
        self.selected = 0;
        if self.renaming.take().is_some() {
            cx.emit(PaletteEvent::RenameClosed);
        }
        self.scroll.scroll_to_item(0);
        let placeholder = category.placeholder(cx);
        self.query.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            state.focus(window, cx);
        });
        self.refresh_rows(cx);
        cx.notify();
    }

    /// The workspaces changed while the switcher is open (an agent started,
    /// finished or asked something): re-list them in place, keeping the
    /// rows in the order the switcher shows them — a background reorder
    /// must not move the highlight to another workspace — with their
    /// details updated; workspaces that came append at the end, ones that
    /// are gone drop. A row is matched by its workspace's id — its
    /// identity, which a rename or a duplicate name never confuses and
    /// which stays put when a workspace closing behind the switcher
    /// compacts the saved indices — not by that index, so the survivors
    /// keep their places and the highlight stays on the workspace the
    /// arrows picked. Each refreshed workspace is matched once; a rename
    /// follows the id the workspace keeps
    /// ([`Self::workspace_renamed`]), so the renamed row keeps its place.
    /// The highlight follows the workspace it was on, wherever the merged
    /// rows draw it now — not the position it sat at.
    pub fn set_workspaces(&mut self, workspaces: Vec<WorkspaceRow>, cx: &mut Context<Self>) {
        let picked = self.picked_identity();
        let mut came = workspaces;
        let mut merged: Vec<WorkspaceRow> = self
            .workspaces
            .iter()
            .filter_map(|shown| {
                let at = came.iter().position(|row| row.id == shown.id)?;
                Some(came.remove(at))
            })
            .collect();
        merged.extend(came);
        self.workspaces = merged;
        self.refresh_rows(cx);
        // A rename in progress whose workspace shows no row — deleted
        // behind the switcher, or its edit still held while the rows the
        // new state draws don't include it — cancels through the same
        // focus-aware path.
        self.cancel_unshown_rename(cx);
        self.restore_picked(picked);
        cx.notify();
    }

    /// The workspace committed `name` — from wherever the rename came:
    /// the switcher's own, the CLI (`gsd workspace rename`), the sidebar's
    /// rename field. The workspace makes the name unique itself (renaming
    /// `beta` to `alpha` when another workspace has it commits `alpha 2`),
    /// so the row takes the committed name at once — the typed one may
    /// never be what the workspace committed, and the query may no longer
    /// match the new name, shifting the rows after it. The row is matched
    /// by the workspace's id — its identity, which a deletion behind the
    /// switcher, a duplicate name or the rename itself never confuses. The
    /// highlight follows the workspace it sat on, wherever the rebuilt
    /// rows draw it: a position kept as a number would land on another
    /// workspace.
    pub fn workspace_renamed(&mut self, id: WorkspaceId, name: String, cx: &mut Context<Self>) {
        let picked = self.picked_identity();
        if let Some(row) = self.workspaces.iter_mut().find(|row| row.id == id) {
            row.name = name;
        }
        self.refresh_rows(cx);
        // A rename from elsewhere may take the edited workspace out of
        // the rows the search draws (the new name no longer matches): an
        // edit that draws nowhere cancels, or its commit would overwrite
        // the rename with the value the invisible field still holds.
        self.cancel_unshown_rename(cx);
        self.restore_picked(picked);
        cx.notify();
    }

    /// Cancel an inline rename whose workspace draws no row among the
    /// rows just rebuilt: deleted behind the switcher, or its name no
    /// longer matched by the search. Its field may well hold the
    /// keyboard, so the search field takes it on the next render
    /// ([`Self::refocus_pending`]); with a Window at hand
    /// ([`Self::refocus`]) it takes it at once.
    fn cancel_unshown_rename(&mut self, cx: &App) {
        let rows = &self.rows;
        let gone = self
            .renaming
            .take_if(|renaming| !rows.iter().any(|row| row.workspace == Some(renaming.id)));
        if let Some(gone) = gone {
            self.refocus_pending = Some(gone.input.focus_handle(cx));
        }
    }

    /// Give the keyboard back to the switcher's active input: a change
    /// behind it cancelled an inline rename whose field held it (then the
    /// search field takes it, on the next render when no Window is at
    /// hand where the change that owes it arrived), or a workspace was
    /// created or deleted behind it and the switch moved the keyboard to
    /// a pane. An inline rename still running keeps it — restoring the
    /// search field instead would send the typing there while Enter still
    /// committed the half-edited name. Deferred to the end of the
    /// turn, so it is safe from a render that consumes
    /// [`Self::refocus_pending`] too.
    pub fn refocus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refocus_pending = None;
        let input = self
            .renaming
            .as_ref()
            .map(|renaming| renaming.input.clone())
            .unwrap_or_else(|| self.query.clone());
        window.defer(cx, move |window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.notify();
    }

    /// What the highlight sits on, to follow it across the rebuild a
    /// refresh does: its workspace's id on a workspace row — or, on any
    /// other row (a command, the browse row, a recent folder), the row's
    /// action and its place among the rows sharing it, which a rebuild
    /// that only shifts the rows around it never changes, so a workspace
    /// created behind the switcher moves the highlight with the command
    /// it picked instead of onto the new workspace's row. The position
    /// comes along, as the one captured before the rebuild: the rebuilt
    /// rows may clamp the highlight on their way in
    /// ([`Self::refresh_rows`]), and whether the picked row moved is
    /// judged against the position it sat at
    /// ([`Self::restore_picked`]), not the clamped one.
    fn picked_identity(&self) -> Option<(Picked, usize)> {
        let row = self.rows.get(self.selected)?;
        let picked = match row.workspace {
            Some(id) => Picked::Workspace(id),
            None => {
                let action = row.action.clone();
                // The n-th row sharing the action: which twin the
                // highlight sits on.
                let ordinal = self.rows[..self.selected]
                    .iter()
                    .filter(|row| row.workspace.is_none() && row.action == action)
                    .count();
                Picked::Action(action, ordinal)
            }
        };
        Some((picked, self.selected))
    }

    /// Put the highlight back on the row it was on, wherever the rebuilt
    /// rows draw it now. A rebuild can drop or add rows and shift every
    /// row after the gap, so a position kept as a number would name
    /// another workspace — or land on a workspace's row when the row
    /// the arrows picked was a command; a workspace whose row is gone
    /// leaves the highlight where the rebuild left it. A row sharing its
    /// action with others ([`Picked::Action`]) is followed to the twin
    /// it sat on. The list scrolls only when the highlighted row moved
    /// in the rebuild (a rename that matches the query better), as the
    /// arrows do — judged against the position captured before the
    /// rebuild, not the one the rebuilt rows clamp the highlight to: a
    /// workspace deleted above the last row shrinks the list, the clamp
    /// lands the highlight on the new last row and the picked row
    /// resolves right there, so the clamped position would read as no
    /// move and leave the highlight off-screen. A refresh that leaves
    /// the row where it was never touches the scroll: a list the wheel
    /// moved away from the highlight stays where the user left it until
    /// the highlighted row itself moves.
    fn restore_picked(&mut self, picked: Option<(Picked, usize)>) {
        let Some((picked, was)) = picked else {
            return;
        };
        let at = match picked {
            Picked::Workspace(id) => self.rows.iter().position(|row| row.workspace == Some(id)),
            // The n-th row sharing the action; when the rebuild dropped
            // some of its twins, the last one left keeps the highlight.
            Picked::Action(action, ordinal) => {
                let mut found = None;
                let mut seen = 0;
                for (at, row) in self.rows.iter().enumerate() {
                    if row.workspace.is_none() && row.action == action {
                        found = Some(at);
                        if seen == ordinal {
                            break;
                        }
                        seen += 1;
                    }
                }
                found
            }
        };
        if let Some(at) = at
            && at != was
        {
            self.selected = at;
            let line = self
                .lines
                .iter()
                .position(|l| matches!(l, Line::Row(i) if *i == self.selected))
                .unwrap_or(0);
            // Keep the group header in view above the first row.
            self.scroll
                .scroll_to_item(if self.selected == 0 { 0 } else { line });
        }
    }

    /// The workspace the highlight sits on, as its live index and the
    /// name its row shows. For the app's integration tests, which
    /// cannot reach the rows: what the switcher shows is what they
    /// assert on.
    #[cfg(test)]
    pub(crate) fn picked(&self) -> Option<(usize, String)> {
        let row = self.rows.get(self.selected)?;
        let id = row.workspace?;
        let workspace = self.workspaces.iter().find(|w| w.id == id)?;
        Some((workspace.index, row.title.clone()))
    }

    /// The create row the search draws, as its detail text and the folder
    /// its action creates in, for the app's integration tests, which
    /// cannot reach the rows. None when the search draws none.
    #[cfg(test)]
    pub(crate) fn create_row(&self) -> Option<(String, PathBuf)> {
        let row = self
            .rows
            .iter()
            .find(|row| matches!(row.action, PaletteAction::CreateWorkspace { .. }))?;
        let PaletteAction::CreateWorkspace { root, .. } = &row.action else {
            unreachable!("the row was just matched")
        };
        Some((row.detail.clone(), root.clone()))
    }

    /// Only what their agents do changed: the rows stay, and with them the
    /// one Enter runs. The workspaces they name may have moved or gone since:
    /// each takes its own's activity, or keeps what it had.
    pub fn set_activity(&mut self, workspaces: Vec<WorkspaceRow>, cx: &mut Context<Self>) {
        for shown in &mut self.workspaces {
            if let Some(now) = workspaces.iter().find(|now| now.id == shown.id) {
                shown.activity = now.activity;
            }
        }
        cx.notify();
    }
}

/// The workspace switcher's keys as caps: ⌃ ⌘ K on a Mac; elsewhere Ctrl Alt
/// K, with the command key chosen in Ctrl's place (Super Alt K).
fn switch_keys(cx: &App) -> Vec<SharedString> {
    if cfg!(target_os = "macos") {
        return ["⌃", "⌘", "K"].map(SharedString::from).to_vec();
    }
    let (command, desktop) = crate::shared::command_key::current(cx);
    let keys = command_key::keys("ctrl-cmd-k", "ctrl-alt-k", command, desktop);
    command_key::display(&keys, desktop)
        .split('+')
        .map(|cap| SharedString::from(cap.to_owned()))
        .collect()
}
