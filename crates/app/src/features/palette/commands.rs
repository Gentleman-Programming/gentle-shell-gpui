//! The command rows: the app's screens and pane commands, and the rows of
//! the backend's slash commands.

use gpui_kit::assets::IconName;

use gentle_core::commands::{self, SlashCommand};

use crate::shared::ui;

use super::{BrowserCard, CardCommand, PaletteAction, Row, TabLayout};

/// The app's own commands. `shortcuts` holds the keys bound right now to the
/// commands that show them live (`detail` ends with them).
pub(super) fn screen_rows(
    tab_layout: TabLayout,
    shortcuts: &[(PaletteAction, String)],
) -> Vec<Row> {
    let live = |detail: &str, action: &PaletteAction| match shortcuts
        .iter()
        .find(|(bound, _)| bound == action)
    {
        Some((_, keys)) => format!("{detail} ({keys})"),
        None => detail.to_string(),
    };
    let row = |icon, title: &str, detail: &str, action| Row {
        icon,
        title: title.into(),
        meta: String::new(),
        detail: detail.into(),
        group: "Gentle Shell",
        action,
        workspace: None,
        current: false,
    };
    let mut rows = vec![
        row(
            IconName::Users,
            "Agents",
            &format!(
                "Helpers working for this session ({})",
                ui::shortcut_shift("A")
            ),
            PaletteAction::Agents,
        ),
        row(
            IconName::Route,
            "Profiles",
            "Model and effort per agent; profiles as tabs",
            PaletteAction::Profiles,
        ),
        row(
            IconName::RotateCcwClock,
            "Sessions",
            "Resume a previous conversation",
            PaletteAction::Sessions,
        ),
        row(
            IconName::Globe,
            "External workspaces",
            "Discover running agents on local and remote machines",
            PaletteAction::ExternalWorkspaces,
        ),
        row(
            IconName::Brain,
            "Memory",
            "Browse and search Engram, the persistent memory",
            PaletteAction::Memory,
        ),
        row(
            IconName::BookOpen,
            "Architecture docs",
            "ADRs, C4, data, states and flows, written and kept current by the agent",
            PaletteAction::Docs,
        ),
        row(
            IconName::GitGraph,
            "Git",
            "Commits as a graph, branches, tags, pull, push, cherry-pick, revert and reset",
            PaletteAction::History,
        ),
        row(
            IconName::Smartphone,
            "Devices",
            "Launch an Android emulator or iOS simulator and watch it",
            PaletteAction::Devices,
        ),
        row(
            IconName::Gauge,
            "Usage & stats",
            "Subscription windows and local token/cost stats",
            PaletteAction::Usage,
        ),
        row(
            IconName::KeyRound,
            "Providers",
            "Sign in with a subscription or an API key",
            PaletteAction::Providers,
        ),
        row(
            IconName::Settings,
            "Settings",
            "Gentle Shell configuration",
            PaletteAction::Settings,
        ),
        row(
            IconName::Settings,
            "Open keymap file",
            "Your shortcuts and the leader key (keymap.json)",
            PaletteAction::OpenKeymap,
        ),
        row(
            IconName::RotateCcwClock,
            "Reload keymap",
            "Apply keymap.json now, without restarting",
            PaletteAction::ReloadKeymap,
        ),
        row(
            IconName::CircleCheck,
            "Setup & requirements",
            "Check Node, Gentle Shell, providers and extras; install what's missing",
            PaletteAction::Setup,
        ),
        row(
            IconName::Sparkles,
            "Welcome screen",
            "The first-run screen: the intro, then the install sequence",
            PaletteAction::Welcome,
        ),
        row(
            IconName::Folder,
            "Browse folders",
            &format!(
                "Open Gentle Shell in any folder, oil-style ({})",
                ui::shortcut("O")
            ),
            PaletteAction::OpenExplorer,
        ),
        row(
            IconName::Terminal,
            "Install `gsd` command",
            "Type gsd in any terminal folder to open it here as a workspace",
            PaletteAction::InstallGsd,
        ),
        row(
            IconName::Plus,
            "New session",
            &format!(
                "A fresh conversation in a new agent tab ({})",
                ui::shortcut("N")
            ),
            PaletteAction::NewTab,
        ),
        row(
            IconName::Bot,
            "New agent tab",
            &format!("Another agent in the same folder ({})", ui::shortcut("T")),
            PaletteAction::NewTab,
        ),
        row(
            IconName::SquareTerminal,
            "New terminal tab",
            "A shell in the same folder",
            PaletteAction::NewTerminalTab,
        ),
        row(
            IconName::PenTool,
            "New canvas tab",
            &format!(
                "A whiteboard for ink, shapes, notes and images ({})",
                ui::platform_shortcut("⌘⇧E", "Ctrl+Alt+Shift+E")
            ),
            PaletteAction::NewCanvasTab,
        ),
        row(
            IconName::Building2,
            "Gentle Tower",
            "Every session as a floor of its project's building: tasks, talk, artifacts, cost",
            PaletteAction::Screen(gentle_core::commands::Screen::Tower),
        ),
        row(
            IconName::LayoutDashboard,
            "New pane (tiled)",
            &format!(
                "Same kind of pane, tiled beside the focused one ({})",
                ui::platform_shortcut("⌘D", "Ctrl+Shift+D")
            ),
            PaletteAction::TilePane,
        ),
        row(
            IconName::Columns2,
            "Split right",
            "Same kind of pane to the right of this one",
            PaletteAction::SplitRight,
        ),
        row(
            IconName::Columns2,
            "Split left",
            "Same kind of pane to the left of this one",
            PaletteAction::SplitLeft,
        ),
        row(
            IconName::Rows2,
            "Split down",
            &format!(
                "Same kind of pane below this one ({})",
                ui::platform_shortcut("⌘⇧D", "Ctrl+Shift+E")
            ),
            PaletteAction::SplitDown,
        ),
        row(
            IconName::Rows2,
            "Split up",
            "Same kind of pane above this one",
            PaletteAction::SplitUp,
        ),
        row(
            IconName::ArrowLeft,
            "Focus pane left",
            "Move focus to the pane on the left",
            PaletteAction::FocusPaneLeft,
        ),
        row(
            IconName::ArrowRight,
            "Focus pane right",
            "Move focus to the pane on the right",
            PaletteAction::FocusPaneRight,
        ),
        row(
            IconName::ArrowUp,
            "Focus pane up",
            "Move focus to the pane above",
            PaletteAction::FocusPaneUp,
        ),
        row(
            IconName::ArrowDown,
            "Focus pane down",
            "Move focus to the pane below",
            PaletteAction::FocusPaneDown,
        ),
        row(
            IconName::ArrowLeftRight,
            "Resize pane left",
            "Move the focused pane's left edge",
            PaletteAction::ResizePaneLeft,
        ),
        row(
            IconName::ArrowLeftRight,
            "Resize pane right",
            "Move the focused pane's right edge",
            PaletteAction::ResizePaneRight,
        ),
        row(
            IconName::ArrowUpDown,
            "Resize pane up",
            "Move the focused pane's top edge",
            PaletteAction::ResizePaneUp,
        ),
        row(
            IconName::ArrowUpDown,
            "Resize pane down",
            "Move the focused pane's bottom edge",
            PaletteAction::ResizePaneDown,
        ),
        row(
            IconName::LayoutDashboard,
            "Pane mode",
            "Sticky keys: hjkl move, HJKL resize, v s split, x close, Esc exits",
            PaletteAction::TogglePaneMode,
        ),
        row(
            IconName::Bot,
            "New agent pane",
            "Split with an agent beside the focused pane",
            PaletteAction::NewAgentPane,
        ),
        row(
            IconName::SquareTerminal,
            "New terminal pane",
            "Split with a terminal beside the focused pane",
            PaletteAction::NewTerminalPane,
        ),
        row(
            IconName::ExternalLink,
            "Move pane to new tab",
            "The focused pane leaves this split for a tab of its own",
            PaletteAction::MoveToNewTab,
        ),
        row(
            IconName::Ungroup,
            "Unsplit tab",
            "Every pane of this tab in a tab of its own",
            PaletteAction::UnsplitTab,
        ),
        row(
            IconName::X,
            "Close pane",
            &format!("The last pane closes its tab ({})", ui::shortcut("W")),
            PaletteAction::ClosePane,
        ),
        row(
            IconName::RotateCcwClock,
            "Reopen closed pane",
            &format!(
                "The last pane or tab closed, where it was ({})",
                ui::platform_shortcut("⌥⌘T", "Ctrl+Alt+Shift+T")
            ),
            PaletteAction::ReopenClosed,
        ),
        match tab_layout {
            TabLayout::Horizontal => row(
                IconName::PanelLeft,
                "View: Show tabs vertically",
                "Move tabs from the top bar into the left sidebar",
                PaletteAction::SetTabLayout(TabLayout::Vertical),
            ),
            TabLayout::Vertical => row(
                IconName::List,
                "View: Show tabs horizontally",
                "Move tabs from the sidebar back into the top bar",
                PaletteAction::SetTabLayout(TabLayout::Horizontal),
            ),
        },
        row(
            IconName::PanelRight,
            "View: Minimal layout",
            "Switch to the saved Minimal preset",
            PaletteAction::SetLayoutPreset(crate::features::workspaces::LayoutPreset::Minimal),
        ),
        row(
            IconName::LayoutDashboard,
            "View: Expanded layout",
            "Switch to the saved Expanded preset",
            PaletteAction::SetLayoutPreset(crate::features::workspaces::LayoutPreset::Expanded),
        ),
        row(
            IconName::Files,
            "Files",
            "Show or hide the Files panel",
            PaletteAction::OpenFiles,
        ),
        row(
            IconName::GitBranch,
            "Git changes",
            "Show or hide Changes and Branches",
            PaletteAction::OpenGit,
        ),
        row(
            IconName::PanelRight,
            "Toggle Files sidebar",
            &format!(
                "Show or hide Files / Changes / Branches on the right ({})",
                ui::shortcut("B")
            ),
            PaletteAction::ToggleSidebar,
        ),
        row(
            IconName::MessageSquare,
            "Focus composer",
            &format!(
                "Focus the active agent pane's composer ({})",
                ui::platform_shortcut("⌘L", "Ctrl+Shift+L")
            ),
            PaletteAction::FocusComposer,
        ),
        row(
            IconName::Files,
            "Focus Files",
            &format!(
                "Show the Files sidebar and focus the file tree ({})",
                ui::platform_shortcut("⌘⇧B", "Ctrl+Shift+B")
            ),
            PaletteAction::FocusFiles,
        ),
        row(
            IconName::Diff,
            "Focus Git changes",
            &format!(
                "Show the Files sidebar and focus the changes list ({})",
                ui::platform_shortcut("⌘⇧G", "Ctrl+Shift+G")
            ),
            PaletteAction::FocusChanges,
        ),
        row(
            IconName::ArrowRight,
            "Next tab",
            "Switch to the next tab in this workspace",
            PaletteAction::NextTab,
        ),
        row(
            IconName::ArrowLeft,
            "Previous tab",
            "Switch to the previous tab in this workspace",
            PaletteAction::PrevTab,
        ),
        row(
            IconName::ArrowRight,
            "Next workspace",
            &live(
                "Switch to the next workspace in the sidebar",
                &PaletteAction::NextWorkspace,
            ),
            PaletteAction::NextWorkspace,
        ),
        row(
            IconName::ArrowLeft,
            "Previous workspace",
            &live(
                "Switch to the previous workspace in the sidebar",
                &PaletteAction::PrevWorkspace,
            ),
            PaletteAction::PrevWorkspace,
        ),
        row(
            IconName::Bot,
            "Next agent",
            &live(
                "Switch to the next agent tab in this workspace",
                &PaletteAction::NextAgent,
            ),
            PaletteAction::NextAgent,
        ),
        row(
            IconName::Bot,
            "Previous agent",
            &live(
                "Switch to the previous agent tab in this workspace",
                &PaletteAction::PrevAgent,
            ),
            PaletteAction::PrevAgent,
        ),
        row(
            IconName::ArrowDown,
            "Focus next pane",
            "Move focus to the next pane in this tab",
            PaletteAction::FocusNextPane,
        ),
        row(
            IconName::ArrowUp,
            "Focus previous pane",
            "Move focus to the previous pane in this tab",
            PaletteAction::FocusPrevPane,
        ),
    ];
    for n in 1..=9 {
        rows.push(row(
            IconName::Hash,
            &format!("Go to tab {n}"),
            &format!(
                "Switch to a tab by number; 9 is the last tab ({})",
                ui::shortcut(&n.to_string())
            ),
            PaletteAction::ActivateTab(n),
        ));
    }
    rows
}

/// The rows of the browser card that had the keyboard: what it can do now.
/// A maximized card restores, a floating one maximizes (a docked one stays
/// in its column); any hides or closes.
pub(super) fn card_rows(card: BrowserCard) -> Vec<Row> {
    let BrowserCard {
        stage,
        title,
        maximized,
        docked,
    } = card;
    let row = |icon, name: &str, detail: String, command| Row {
        icon,
        title: name.into(),
        meta: String::new(),
        detail,
        group: "Browser card",
        action: PaletteAction::BrowserCard { stage, command },
        workspace: None,
        current: false,
    };
    let mut rows = Vec::new();
    if maximized {
        rows.push(row(
            IconName::Minimize2,
            "Restore browser card",
            format!("{title} back to its size and place (Esc)"),
            CardCommand::Restore,
        ));
    } else if !docked {
        rows.push(row(
            IconName::Maximize2,
            "Maximize browser card",
            format!("{title} fills the window (or double-click its header)"),
            CardCommand::Maximize,
        ));
    }
    rows.push(row(
        IconName::Minus,
        "Hide browser card",
        format!("{title} waits in the instance tray"),
        CardCommand::Hide,
    ));
    rows.push(row(
        IconName::X,
        "Close browser card",
        format!("{title} closes, page and all"),
        CardCommand::Close,
    ));
    rows
}

/// The row of a slash command: `None` for commands that do nothing over RPC;
/// terminal-only Gentle Shell ones open their native screen if available;
/// unsupported commands stay visible as disabled SOON rows.
pub(super) fn command_row(command: SlashCommand) -> Option<Row> {
    let pending = command.is_soon();
    let SlashCommand {
        name,
        description: detail,
        ..
    } = command;
    if commands::hidden(&name) {
        return None;
    }
    let (group, icon) = if name.starts_with("skill:") {
        ("Skills", IconName::Zap)
    } else if name.starts_with("gentle:") {
        ("Gentle commands", IconName::Command)
    } else {
        ("Commands", IconName::Command)
    };
    let action = match commands::route(&name) {
        Some(screen) => PaletteAction::Screen(screen),
        None => PaletteAction::Command(name.clone()),
    };
    Some(Row {
        icon,
        title: format!("/{name}"),
        meta: if pending {
            "SOON".to_string()
        } else {
            String::new()
        },
        detail,
        group,
        action,
        workspace: None,
        current: false,
    })
}

#[cfg(test)]
mod tests {
    use gentle_core::commands::{Screen, SlashCommand};

    use super::super::{BrowserCard, CardCommand, PaletteAction, TabLayout};
    use super::{card_rows, command_row, screen_rows};

    fn command(name: &str, detail: &str, terminal: bool) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: detail.into(),
            terminal,
            pending: false,
        }
    }

    fn action(name: &str) -> Option<PaletteAction> {
        command_row(command(name, "detail", false)).map(|row| row.action)
    }

    #[test]
    fn tab_placement_command_matches_current_layout() {
        for (current, expected_title, target, absent) in [
            (
                TabLayout::Horizontal,
                "View: Show tabs vertically",
                TabLayout::Vertical,
                "View: Show tabs horizontally",
            ),
            (
                TabLayout::Vertical,
                "View: Show tabs horizontally",
                TabLayout::Horizontal,
                "View: Show tabs vertically",
            ),
        ] {
            let rows = screen_rows(current, &[]);
            assert!(rows.iter().any(|row| {
                row.title == expected_title && row.action == PaletteAction::SetTabLayout(target)
            }));
            assert!(!rows.iter().any(|row| row.title == absent));
        }
    }

    /// The workspace and agent commands show the keys bound to them now
    /// (read from the live keymap by the caller), and none when unbound.
    #[test]
    fn workspace_and_agent_commands_show_their_live_keys() {
        let keys = [
            (PaletteAction::NextWorkspace, "⌃⌘]".to_string()),
            (PaletteAction::NextAgent, "⌃Space ]".to_string()),
        ];
        let rows = screen_rows(TabLayout::Horizontal, &keys);
        let row = |action: PaletteAction| {
            rows.iter()
                .find(|row| row.action == action)
                .map(|row| (row.title.as_str(), row.detail.as_str()))
                .unwrap_or_else(|| panic!("no row for {action:?}"))
        };
        assert_eq!(
            row(PaletteAction::NextWorkspace),
            (
                "Next workspace",
                "Switch to the next workspace in the sidebar (⌃⌘])"
            )
        );
        assert_eq!(
            row(PaletteAction::PrevWorkspace),
            (
                "Previous workspace",
                "Switch to the previous workspace in the sidebar"
            )
        );
        assert_eq!(
            row(PaletteAction::NextAgent),
            (
                "Next agent",
                "Switch to the next agent tab in this workspace (⌃Space ])"
            )
        );
        assert_eq!(
            row(PaletteAction::PrevAgent),
            (
                "Previous agent",
                "Switch to the previous agent tab in this workspace"
            )
        );
    }

    #[test]
    fn backend_commands_skip_dead_ones_and_open_native_screens() {
        assert_eq!(action("gentle:desktop"), None);
        assert_eq!(action("gentle-ui:event"), None);
        assert_eq!(action("gentle:guide"), None);
        assert_eq!(action("gentle:panel"), None);
        assert_eq!(
            command_row(command("tree", "Pending", false)).unwrap().meta,
            "SOON"
        );
        let mut future = command("gentle:future-terminal", "Future", false);
        future.pending = gentle_core::commands::extension_pending(&future.name, Some(false));
        assert_eq!(command_row(future).unwrap().meta, "SOON");
        let mut external = command("custom:command", "Third-party command", false);
        external.pending = gentle_core::commands::extension_pending(&external.name, Some(false));
        let row = command_row(external).unwrap();
        assert!(row.meta.is_empty());
        assert_eq!(row.action, PaletteAction::Command("custom:command".into()));
        assert_eq!(
            action("gentle:usage"),
            Some(PaletteAction::Screen(Screen::Usage))
        );
        assert_eq!(
            action("gentle:profiles"),
            Some(PaletteAction::Screen(Screen::Profiles))
        );
        assert_eq!(
            action("gentle:doctor"),
            Some(PaletteAction::Command("gentle:doctor".into()))
        );
        let row = command_row(command("gentle:stats", "Local stats", false)).unwrap();
        assert_eq!(
            (row.title.as_str(), row.detail.as_str(), row.meta.as_str()),
            ("/gentle:stats", "Local stats", "")
        );
    }

    #[test]
    fn browser_card_offers_what_it_can_do_now() {
        let actions = |maximized, docked| {
            card_rows(BrowserCard {
                stage: 3,
                title: "localhost:5173".into(),
                maximized,
                docked,
            })
            .into_iter()
            .map(|row| row.action)
            .collect::<Vec<_>>()
        };
        let card = |command| PaletteAction::BrowserCard { stage: 3, command };
        let (hide, close) = (card(CardCommand::Hide), card(CardCommand::Close));
        assert_eq!(
            actions(false, false),
            [card(CardCommand::Maximize), hide.clone(), close.clone()]
        );
        assert_eq!(
            actions(true, false),
            [card(CardCommand::Restore), hide.clone(), close.clone()]
        );
        assert_eq!(actions(false, true), [hide, close]);
    }

    /// "New session" opens it in a new agent tab (⌘N), never in place of
    /// the conversation shown.
    #[test]
    fn new_session_opens_a_new_agent_tab() {
        let rows = screen_rows(TabLayout::Horizontal, &[]);
        let row = rows.iter().find(|row| row.title == "New session").unwrap();
        assert_eq!(row.action, PaletteAction::NewTab);
        assert_eq!(
            row.detail,
            format!(
                "A fresh conversation in a new agent tab ({})",
                crate::shared::ui::shortcut("N")
            )
        );
    }

    #[test]
    fn terminal_only_pi_built_ins_are_marked() {
        let row = command_row(command("tree", "Navigate session tree", true)).unwrap();
        assert_eq!(row.meta, "SOON");
        assert_eq!(row.action, PaletteAction::Command("tree".into()));
        assert_eq!(
            command_row(command("tree", "Tree", false)).unwrap().meta,
            "SOON"
        );
    }

    #[test]
    fn native_pi_screens_are_not_marked_terminal() {
        for (name, screen) in [
            ("model", Screen::Model),
            ("thinking", Screen::Thinking),
            ("settings", Screen::Settings),
            ("resume", Screen::Resume),
            ("login", Screen::Login),
            ("logout", Screen::Logout),
            ("session", Screen::SessionInfo),
            ("fork", Screen::Fork),
            ("hotkeys", Screen::Hotkeys),
            ("changelog", Screen::Changelog),
            ("bug", Screen::Bug),
            ("gentle:music", Screen::Music),
            ("gentle:customize", Screen::Settings),
            ("history", Screen::PromptHistory),
            ("gentle:persona", Screen::Persona),
            ("gentle:status", Screen::Status),
            ("gentle:mode", Screen::Permission),
            ("gentle:yolo", Screen::Permission),
            ("gentle:review-mode", Screen::ReviewMode),
        ] {
            let row = command_row(command(name, "Picker", true)).unwrap();
            assert!(row.meta.is_empty());
            assert_eq!(row.action, PaletteAction::Screen(screen));
        }
    }
}
