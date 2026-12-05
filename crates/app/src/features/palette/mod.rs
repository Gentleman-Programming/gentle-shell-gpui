//! The switcher (⌘K), after Tern's: one search field over segmented
//! categories — the app's screens and pane commands plus every Gentle Shell
//! slash command the backend reports, the window's workspaces (switch,
//! rename, delete, create), files under the workspace root and git branches.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use gentle_core::commands::Screen;
use gentle_core::fuzzy::{FileEntry, Needle};

use crate::features::workspaces::{LayoutPreset, TabLayout};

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
    ToggleSidebar,
    /// Compact the vertical tab sidebar to its icon rail, or expand it.
    ToggleCompactSidebar,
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
    RenameWorkspace {
        index: usize,
        name: String,
    },
    DeleteWorkspace(usize),
    /// A new workspace named `name`, rooted at the current folder. One in
    /// another folder comes from the explorer ([`Self::OpenExplorer`]).
    CreateWorkspace {
        name: String,
    },
    /// Show the workspace at a recent folder, creating it when there is none.
    OpenFolder(PathBuf),
    /// Select the machine whose key it is, as its row in the sidebar's
    /// Machines does: ⌘O browses its folders.
    SelectMachine(String),
    /// Show the tab following another machine's session, or open one.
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
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    All,
    Commands,
    Workspaces,
    Files,
    Branches,
}

const CATEGORIES: [(Category, &str); 5] = [
    (Category::All, "All"),
    (Category::Commands, "Commands"),
    (Category::Workspaces, "Workspaces"),
    (Category::Files, "Files"),
    (Category::Branches, "Branches"),
];

impl Category {
    fn placeholder(self) -> &'static str {
        match self {
            Category::All => "Search commands, workspaces, files…",
            Category::Commands => "Type a command or screen…",
            Category::Workspaces => "Find or create a workspace…",
            Category::Files => "Find a file…",
            Category::Branches => "Find a branch…",
        }
    }
}

/// A workspace as the switcher lists it.
#[derive(Clone, Debug)]
pub struct WorkspaceRow {
    /// Index in the window's workspace list.
    pub index: usize,
    pub name: String,
    pub tabs: usize,
    pub current: bool,
    pub activity: Activity,
}

/// What a workspace's agents are doing: how many work and how many wait on
/// you (an agent that waits isn't counted as working).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub working: usize,
    pub needs_you: usize,
}

pub struct PaletteInput {
    /// Slash commands of the active agent pane.
    pub commands: Vec<gentle_core::commands::SlashCommand>,
    pub workspaces: Vec<WorkspaceRow>,
    /// Folders recently opened or closed as workspaces, most recent first,
    /// without those open now.
    pub recent: Vec<PathBuf>,
    /// The current workspace's root, for files and branches.
    pub root: PathBuf,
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
    group: &'static str,
    action: PaletteAction,
    /// Workspace rows get rename/delete buttons.
    workspace: Option<usize>,
    current: bool,
}

enum Line {
    Header(&'static str),
    Row(usize),
}

pub(crate) const MAX_FILES: usize = 20_000;

pub struct PaletteView {
    query: Entity<InputState>,
    category: Category,
    selected: usize,
    commands: Vec<Row>,
    workspaces: Vec<WorkspaceRow>,
    recent: Vec<PathBuf>,
    root: PathBuf,
    files: Option<Vec<FileEntry>>,
    branches: Option<Vec<Branch>>,
    renaming: Option<(usize, Entity<InputState>)>,
    /// The query as last matched.
    needle: Needle,
    /// Matched rows and their display lines, recomputed by
    /// [`Self::refresh_rows`] when the query, category or sources change.
    rows: Vec<Row>,
    lines: Vec<Line>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<PaletteEvent> for PaletteView {}

impl PaletteView {
    pub fn new(input: PaletteInput, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(input.category.placeholder()));
        query.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.selected = 0;
                this.scroll.scroll_to_item(0);
                this.refresh_rows(cx);
                cx.notify();
            }
        });
        let mut commands = input.browser_card.map(card_rows).unwrap_or_default();
        commands.extend(screen_rows(input.tab_layout, cx));
        commands.extend(input.commands.into_iter().filter_map(command_row));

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

        let mut this = Self {
            query,
            category: input.category,
            selected: 0,
            commands,
            workspaces: input.workspaces,
            recent: input.recent,
            root: input.root,
            files: None,
            branches: None,
            renaming: None,
            needle: Needle::default(),
            rows: Vec::new(),
            lines: Vec::new(),
            scroll: ScrollHandle::new(),
            _subscriptions: vec![subscription],
            _tasks: vec![files, branches],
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
        self.renaming = None;
        self.scroll.scroll_to_item(0);
        self.query.update(cx, |state, cx| {
            state.set_placeholder(category.placeholder(), window, cx);
            state.focus(window, cx);
        });
        self.refresh_rows(cx);
        cx.notify();
    }

    /// The workspaces changed while the switcher is open (an agent started,
    /// finished or asked something): re-list them in place.
    pub fn set_workspaces(&mut self, workspaces: Vec<WorkspaceRow>, cx: &mut Context<Self>) {
        self.workspaces = workspaces;
        self.refresh_rows(cx);
        cx.notify();
    }
}
