//! Screens drawn over the workspace: palette, settings, providers, sessions,
//! usage, memory, profiles, onboarding; and the surge. Floating web and
//! device cards live in `stages.rs`.

use super::*;
use crate::features::review::{self, NotesToSend, SendMode, Target};
use crate::shared::language;

/// The keymap pop-up: a new one replaces the previous one.
struct KeymapToast;

impl Workspace {
    // ── Screens ─────────────────────────────────────────────────────────────

    /// Show `overlay` and take the keyboard from the pane beneath it, so Esc
    /// (and typing) reach the screen and the workspace's CloseOverlay, never
    /// an agent's Abort or a terminal. `close_overlay` gives it back.
    pub(super) fn show_overlay(
        &mut self,
        overlay: Overlay,
        subscription: Subscription,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &overlay {
            // Their query took the keyboard as they were built.
            Overlay::Palette(_) | Overlay::Explorer(_) => {}
            Overlay::Review(view) => view.focus_handle(cx).focus(window, cx),
            Overlay::Welcome(view) => view.read(cx).focus_handle().clone().focus(window, cx),
            // No focusable root of their own: the workspace's, which the
            // root tracks while an overlay is shown.
            _ => self.focus.focus(window, cx),
        }
        self.overlay = Some((overlay, subscription));
        cx.notify();
    }

    /// Open the switcher on `category`; the same shortcut again closes it, the
    /// other one changes category.
    pub(super) fn open_palette(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((Overlay::Palette(view), _)) = &self.overlay {
            if view.read(cx).category() == category {
                self.close_overlay(window, cx);
            } else {
                view.update(cx, |view, cx| view.set_category(category, window, cx));
            }
            return;
        }
        // Before the switcher takes the keyboard from the card.
        let browser_card = self.focused_card(window, cx);
        self.start_active_session(window, cx);
        let commands = self
            .active_session()
            .map(|t| t.read(cx).commands())
            .unwrap_or_default();
        let workspaces = self.workspace_rows();
        let input = PaletteInput {
            tabs: self.palette_tabs(cx),
            commands,
            workspaces,
            recent: self.recent_folders_without_workspace(),
            root: self.root(),
            category,
            tab_layout: self.tab_layout,
            browser_card,
        };
        let view = cx.new(|cx| PaletteView::new(input, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::Close => this.close_overlay(window, cx),
                PaletteEvent::Run(PaletteAction::RenameWorkspace { index, name }) => {
                    // Renaming happens in place; the switcher stays open.
                    this.rename_workspace(*index, name.clone(), cx);
                }
                PaletteEvent::Run(action) => {
                    this.close_overlay(window, cx);
                    this.run_palette_action(action.clone(), window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Palette(view), subscription, window, cx);
    }

    /// Every workspace as the switcher lists it, with what its agents do.
    pub(super) fn workspace_rows(&self) -> Vec<WorkspaceRow> {
        self.spaces
            .iter()
            .enumerate()
            .map(|(index, space)| WorkspaceRow {
                index,
                name: space.name.clone(),
                tabs: space.tabs.len(),
                current: index == self.current,
                activity: self.space_activity(space),
            })
            .collect()
    }

    /// Lists keymap file problems (one line each) among the notifications and
    /// shows them in a pop-up.
    pub fn report_keymap(
        &mut self,
        messages: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keymap_notice(
            gentle_core::transcript::NoticeLevel::Warning,
            messages,
            window,
            cx,
        );
    }

    /// Keymap messages go to the notification center and, all together, to
    /// one pop-up that replaces the previous one. Problems stay until closed
    /// so they aren't missed; a plain "reloaded" hides by itself.
    fn keymap_notice(
        &mut self,
        level: gentle_core::transcript::NoticeLevel,
        messages: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gentle_core::transcript::NoticeLevel;
        if messages.is_empty() {
            return;
        }
        self.notices.update(cx, |store, cx| {
            for message in messages {
                store.push(
                    level,
                    message.clone(),
                    language::text(cx, "workspace.keymap.title").into(),
                    None,
                    std::time::Instant::now(),
                );
            }
            cx.notify();
        });
        let text = messages.join("\n");
        let note = match level {
            NoticeLevel::Info => Notification::success(text),
            NoticeLevel::Warning => Notification::warning(text).autohide(false),
            NoticeLevel::Error => Notification::error(text).autohide(false),
        };
        window.push_notification(
            note.title(language::text(cx, "workspace.keymap.title"))
                .id::<KeymapToast>(),
            cx,
        );
        cx.notify();
    }

    /// "Open keymap file": creates it from the template when missing (never
    /// overwrites), then opens it in the file viewer.
    fn open_keymap_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gentle_core::transcript::NoticeLevel;
        let leader = crate::shared::keymap::load().leader;
        match crate::shared::keymap::ensure(|| crate::app::keymap_template(&leader, cx)) {
            Ok(path) => {
                if matches!(&self.overlay, Some((Overlay::Settings(_), _))) {
                    self.close_overlay(window, cx);
                }
                self.open_file(path, window, cx);
            }
            Err(e) => self.keymap_notice(NoticeLevel::Error, &[e], window, cx),
        }
    }

    /// "Reload keymap": rebinds every shortcut from the file without a restart.
    fn reload_keymap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gentle_core::transcript::NoticeLevel;
        let messages = crate::app::bind_keys(cx);
        if messages.is_empty() {
            self.keymap_notice(
                NoticeLevel::Info,
                &[language::text(cx, "workspace.keymap.reloaded")],
                window,
                cx,
            );
        } else {
            self.keymap_notice(NoticeLevel::Warning, &messages, window, cx);
        }
    }

    pub(super) fn run_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A palette Tower belongs to the focused pane, not a fallback agent.
        if matches!(action, PaletteAction::Screen(Screen::Tower)) {
            self.open_tower(window, cx);
            return;
        }
        let needs_agent = matches!(
            action,
            PaletteAction::Agents | PaletteAction::Command(_) | PaletteAction::Screen(_)
        );
        if needs_agent {
            self.ensure_agent_built(window, cx);
        }
        let tab = self.active_session();
        match action {
            PaletteAction::Providers => self.open_providers(window, cx),
            PaletteAction::Sessions => self.open_sessions(window, cx),
            PaletteAction::Profiles => self.open_profiles(window, cx),
            PaletteAction::Usage => self.open_usage(window, cx),
            PaletteAction::Memory => self.open_memory(None, Default::default(), window, cx),
            PaletteAction::Docs => self.open_docs(window, cx),
            PaletteAction::History => {
                let cwd = self.active_cwd(cx);
                self.open_history(cwd, window, cx)
            }
            PaletteAction::Devices => self.devices.update(cx, |panel, cx| panel.show(cx)),
            PaletteAction::Settings => self.open_settings(window, cx),
            PaletteAction::AddMachine => self.open_remote_access(window, cx),
            PaletteAction::OpenKeymap => self.open_keymap_file(window, cx),
            PaletteAction::ReloadKeymap => self.reload_keymap(window, cx),
            PaletteAction::Setup => self.open_onboarding(None, window, cx),
            PaletteAction::Welcome => self.open_welcome(None, window, cx),
            PaletteAction::InstallGsd => {
                self.run_install(crate::platform::gsd::install, window, cx)
            }
            #[cfg(target_os = "linux")]
            PaletteAction::DesktopEntry { install } => self.run_desktop_entry(install, window, cx),
            PaletteAction::OpenExplorer => self.open_explorer(window, cx),
            PaletteAction::NewTab => self.on_new_tab(&NewTab, window, cx),
            PaletteAction::NewTerminalTab => self.on_new_terminal_tab(&NewTerminalTab, window, cx),
            PaletteAction::NewCanvasTab => self.on_new_canvas_tab(&NewCanvasTab, window, cx),
            PaletteAction::TilePane => self.tile(None, window, cx),
            PaletteAction::SplitRight => self.split(SplitAxis::Horizontal, None, false, window, cx),
            PaletteAction::SplitDown => self.split(SplitAxis::Vertical, None, false, window, cx),
            PaletteAction::SplitLeft => self.on_split_left(&SplitLeft, window, cx),
            PaletteAction::SplitUp => self.on_split_up(&SplitUp, window, cx),
            PaletteAction::FocusPaneLeft => self.on_focus_pane_left(&FocusPaneLeft, window, cx),
            PaletteAction::FocusPaneRight => self.on_focus_pane_right(&FocusPaneRight, window, cx),
            PaletteAction::FocusPaneUp => self.on_focus_pane_up(&FocusPaneUp, window, cx),
            PaletteAction::FocusPaneDown => self.on_focus_pane_down(&FocusPaneDown, window, cx),
            PaletteAction::ResizePaneLeft => self.on_resize_pane_left(&ResizePaneLeft, window, cx),
            PaletteAction::ResizePaneRight => {
                self.on_resize_pane_right(&ResizePaneRight, window, cx)
            }
            PaletteAction::ResizePaneUp => self.on_resize_pane_up(&ResizePaneUp, window, cx),
            PaletteAction::ResizePaneDown => self.on_resize_pane_down(&ResizePaneDown, window, cx),
            PaletteAction::TogglePaneMode => self.on_toggle_pane_mode(&TogglePaneMode, window, cx),
            PaletteAction::NewAgentPane => self.split_with_kind(PaneKind::Agent, window, cx),
            PaletteAction::NewTerminalPane => self.split_with_kind(PaneKind::Terminal, window, cx),
            PaletteAction::MoveToNewTab => {
                if let Some(pane) = self.focused_pane() {
                    self.move_pane_to_new_tab(pane, None, window, cx)
                }
            }
            PaletteAction::UnsplitTab => self.unsplit_tab(window, cx),
            PaletteAction::ClosePane => self.on_close_pane(&ClosePane, window, cx),
            PaletteAction::ReopenClosed => self.reopen_closed(window, cx),
            PaletteAction::ToggleSidebar => self.request_sidebar(window, cx),
            PaletteAction::BrowseTabs => self.on_browse_tabs(&BrowseTabs, window, cx),
            PaletteAction::ToggleCompactSidebar => self.toggle_sidebar_compact(cx),
            PaletteAction::OpenFiles => self.select_right_tool(LayoutTool::Files, window, cx),
            PaletteAction::OpenGit => self.select_right_tool(LayoutTool::Git, window, cx),
            PaletteAction::SetLayoutPreset(preset) => {
                let mut profiles = self.presentation_snapshot(cx);
                profiles.active = preset;
                self.apply_presentation(profiles, window, cx);
            }
            PaletteAction::FocusComposer => self.on_focus_composer(&FocusComposer, window, cx),
            PaletteAction::FocusFiles => self.on_focus_files(&FocusFiles, window, cx),
            PaletteAction::FocusChanges => self.on_focus_changes(&FocusChanges, window, cx),
            PaletteAction::NextTab => self.on_next_tab(&NextTab, window, cx),
            PaletteAction::PrevTab => self.on_prev_tab(&PrevTab, window, cx),
            PaletteAction::NextWorkspace => self.step_workspace(true, window, cx),
            PaletteAction::PrevWorkspace => self.step_workspace(false, window, cx),
            PaletteAction::NextAgent => self.step_agent(true, window, cx),
            PaletteAction::PrevAgent => self.step_agent(false, window, cx),
            PaletteAction::FocusNextPane => self.on_focus_next_pane(&FocusNextPane, window, cx),
            PaletteAction::FocusPrevPane => self.on_focus_prev_pane(&FocusPrevPane, window, cx),
            PaletteAction::ActivateTab(n) => {
                let index = if n == 9 {
                    self.space().map_or(0, |s| s.tabs.len()).saturating_sub(1)
                } else {
                    n.saturating_sub(1)
                };
                self.activate(index, window, cx);
            }
            PaletteAction::SetTabLayout(layout) => self.set_tab_layout(layout, cx),
            PaletteAction::Agents => {
                if let Some(session) = tab {
                    // Agents is presented by the workspace for its owning
                    // session. Reveal that pane first: active_session can
                    // fall back to an agent in another tab.
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                    }
                    session.update(cx, |s, cx| {
                        s.ensure_started(window, cx);
                        s.open_agents_panel(AgentsTab::Agents, cx);
                    });
                    cx.notify();
                } else {
                    window.push_notification(
                        Notification::info(language::text(
                            cx,
                            "workspace.overlay.need_agent_tab_agents",
                        )),
                        cx,
                    );
                }
            }
            PaletteAction::Command(name) => {
                if let Some(tab) = tab {
                    tab.update(cx, |s, cx| s.run_prompt(format!("/{name}"), cx));
                }
            }
            PaletteAction::Screen(screen) => self.open_screen(screen, tab, window, cx),
            PaletteAction::GoToTab(id) => self.go_to_tab(id, window, cx),
            PaletteAction::SwitchWorkspace(index) => self.switch_workspace(index, window, cx),
            PaletteAction::RenameWorkspace { index, name } => {
                self.rename_workspace(index, name, cx)
            }
            PaletteAction::DeleteWorkspace(index) => {
                self.confirm_delete_workspace(index, window, cx)
            }
            PaletteAction::CreateWorkspace { name } => {
                let root = self.active_cwd(cx);
                self.create_workspace(Some(name), root, window, cx);
            }
            PaletteAction::OpenFolder(folder) => self.show_folder(folder, window, cx),
            PaletteAction::SelectMachine(fingerprint) => {
                self.selected_machine = Some(fingerprint);
                cx.notify();
            }
            PaletteAction::OpenRemoteSession(at) => {
                self.on_open_remote_session(&crate::features::remote::OpenSession(at), window, cx)
            }
            PaletteAction::NewRemoteSession(fingerprint) => {
                self.open_remote_explorer(fingerprint, None, window, cx)
            }
            PaletteAction::OpenFile(path) => self.open_file(path, window, cx),
            PaletteAction::SwitchBranch(branch) => self.confirm_switch_branch(branch, window, cx),
            PaletteAction::OpenWorktree(folder) => self.open_agent_tab(folder, window, cx),
            PaletteAction::BrowserCard { stage, command } => {
                self.run_card_command(stage, command, window, cx)
            }
        }
    }

    /// The folder explorer (⌘O / Ctrl+O), from the focused pane's folder; on
    /// the machine selected in the sidebar's Machines instead, when it is
    /// another than the one the focused pane works on; on that machine,
    /// for its tab, when the focused pane works on another machine
    /// ([`Self::browse_focused_machine`]).
    pub(super) fn open_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Overlay::Explorer(_), _)) = &self.overlay {
            self.close_overlay(window, cx);
            return;
        }
        let focused = self.focused_machine(cx);
        if let Some(fingerprint) = self
            .selected_machine
            .clone()
            .filter(|selected| focused.as_ref() != Some(selected))
        {
            if crate::features::remote::get(cx).is_some_and(|state| {
                state
                    .machines()
                    .iter()
                    .any(|m| m.saved.fingerprint == fingerprint)
            }) {
                self.open_remote_explorer(fingerprint, None, window, cx);
                return;
            }
            // Removed since: back to this computer.
            self.selected_machine = None;
        }
        if let Some(fingerprint) = focused {
            self.browse_focused_machine(fingerprint, window, cx);
            return;
        }
        let dir = self.active_cwd(cx);
        let recent = self.recent_folders();
        let backend = crate::features::backend::saved();
        let view = cx.new(|cx| ExplorerView::new(dir, recent, backend, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ExplorerEvent, window, cx| {
                this.close_overlay(window, cx);
                match event {
                    ExplorerEvent::OpenAgent(folder) => {
                        this.show_folder(folder.clone(), window, cx);
                        // "Open Gentle Shell in this folder": a workspace that
                        // has no agent yet gets one; one that has is shown.
                        if !this.agent_tabs().contains(&true) {
                            this.open_tab(PaneKind::Agent, folder.clone(), None, None, window, cx);
                        }
                    }
                    ExplorerEvent::OpenTerminal(folder) => {
                        this.show_folder(folder.clone(), window, cx);
                        this.open_tab(PaneKind::Terminal, folder.clone(), None, None, window, cx);
                    }
                    ExplorerEvent::OpenFile(path) => this.open_file(path.clone(), window, cx),
                    // Only another machine's explorer offers it; only a
                    // picking one picks.
                    ExplorerEvent::ShowInTab(_) | ExplorerEvent::Pick(_) | ExplorerEvent::Close => {
                    }
                }
            },
        );
        self.show_overlay(Overlay::Explorer(view), subscription, window, cx);
    }

    /// The folder explorer on the machine whose key is `fingerprint`, which
    /// the focused pane works on (⌘O, the Files header): from the folder its
    /// tab's Files (else Git) show there, and a folder picked in it shows in
    /// them instead, for that tab, until it closes or another is picked;
    /// when neither reads that machine, the explorer only opens sessions.
    pub(super) fn browse_focused_machine(
        &mut self,
        fingerprint: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self
            .focused_remote_files(cx)
            .or_else(|| self.focused_remote_git(cx)?.ok())
            .filter(|folder| {
                folder
                    .machine()
                    .is_some_and(|machine| machine.fingerprint() == fingerprint)
            });
        let tab = self.tab().map(|tab| tab.id);
        self.open_remote_explorer(fingerprint, tab.zip(shown), window, cx);
    }

    /// The folder explorer on the machine whose key is `fingerprint`: its
    /// folders, read through its connection; opening one starts a session
    /// there, which opens as a tab once it has started. With `for_tab`, a
    /// tab's id and the folder there it shows: from that folder, and the
    /// folder picked to show in the tab is shown there instead. Why not,
    /// when the machine can't.
    pub(super) fn open_remote_explorer(
        &mut self,
        fingerprint: String,
        for_tab: Option<(usize, crate::features::git::Folder)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let machine = crate::features::remote::get(cx).and_then(|state| {
            let machine = state
                .machines()
                .iter()
                .find(|m| m.saved.fingerprint == fingerprint)?;
            Some((
                machine.saved.name.clone(),
                machine.state == crate::features::remote::MachineState::Connected,
            ))
        });
        let why = match machine {
            None => return,
            Some((name, false)) => {
                Some(language::text(cx, "workspace.machines.not_connected").replace("{}", &name))
            }
            Some((name, true)) => {
                let start = for_tab
                    .as_ref()
                    .map(|(_, folder)| crate::features::explorer::remote_path(folder));
                let view =
                    cx.new(|cx| ExplorerView::remote(fingerprint.clone(), name, start, window, cx));
                let subscription = cx.subscribe_in(
                    &view,
                    window,
                    move |this, _, event: &ExplorerEvent, window, cx| {
                        this.close_overlay(window, cx);
                        match event {
                            ExplorerEvent::OpenAgent(folder) => {
                                let folder = crate::features::explorer::remote_path(folder);
                                if let Err(why) =
                                    crate::features::remote::open_session(&fingerprint, &folder, cx)
                                {
                                    window.push_notification(Notification::warning(why), cx);
                                }
                            }
                            ExplorerEvent::ShowInTab(picked) => {
                                if let Some((tab, shown)) = &for_tab {
                                    let picked = crate::features::explorer::remote_path(picked);
                                    this.tab_remote_roots.insert(*tab, shown.at(picked));
                                    cx.notify();
                                }
                            }
                            _ => {}
                        }
                    },
                );
                self.show_overlay(Overlay::Explorer(view), subscription, window, cx);
                None
            }
        };
        if let Some(why) = why {
            window.push_notification(Notification::warning(why), cx);
        }
    }

    /// Open or attach a terminal of the machine whose key is `fingerprint`:
    /// a tab of its own, or `beside` that pane (as a new pane tiles) when it
    /// is still in the shown tab once the machine answers.
    pub(super) fn open_relay_terminal(
        &mut self,
        fingerprint: &str,
        start: crate::features::remote::StartTerminal,
        beside: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::remote::{self, StartTerminal};
        let existing = match &start {
            StartTerminal::Attach(id) => self.relay_terminal_pane(fingerprint, id, cx),
            StartTerminal::Open { .. } => None,
        };
        if let Some((pane, terminal)) = existing
            && !terminal.can_reattach()
        {
            self.reveal_pane(pane, window, cx);
            return;
        }
        let reconnecting = existing.map(|(pane, _)| pane);
        let unavailable = language::text(cx, "workspace.machines.terminal_unavailable");
        let Some(target) = remote::terminal_target(fingerprint, cx) else {
            window.push_notification(Notification::warning(unavailable), cx);
            return;
        };
        let opening = matches!(start, StartTerminal::Open { .. });
        let machine = target.0.fingerprint.clone();
        let title: SharedString = format!(
            "{} · {}",
            target.0.name,
            language::text(cx, "workspace.pane_kind.terminal")
        )
        .into();
        cx.spawn_in(window, async move |this, cx| {
            let result = remote::start_terminal(target, start, unavailable, cx).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(connection) => {
                    if reconnecting.is_some_and(|pane| {
                        this.relay_terminal_pane(&machine, connection.id(), cx)
                            .is_none_or(|(current, terminal)| {
                                current != pane || !terminal.can_reattach()
                            })
                    }) {
                        // Don't bring back a pane that was closed while attaching.
                        return;
                    }
                    if opening {
                        remote::refresh_terminals(&machine, cx);
                    }
                    this.show_relay_terminal(machine, title, connection, beside, window, cx);
                }
                Err(why) => window.push_notification(Notification::warning(format!("{why:#}")), cx),
            });
        })
        .detach();
    }

    pub(super) fn on_browse_machine(
        &mut self,
        action: &crate::features::remote::BrowseMachine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_explorer(action.0.clone(), None, window, cx);
    }

    /// Show the workspace rooted at `folder`, creating it empty when there's
    /// none: the caller opens the tab it wants. `gsd <folder>` and the
    /// explorer both land here.
    pub(super) fn show_folder(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = workspaces::root_key(folder);
        match workspaces::find_root(self.spaces.iter().map(|s| &s.root), &folder) {
            Some(index) => self.switch_workspace(index, window, cx),
            None => self.create_workspace(None, folder, window, cx),
        }
    }

    /// Run a user-requested installation off the UI thread and report its result.
    fn run_install(
        &mut self,
        action: impl FnOnce() -> Result<String, String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { action() })
                .await;
            let _ = cx.update(|window, cx| {
                let note = match result {
                    Ok(message) => Notification::success(message),
                    Err(message) => Notification::error(message),
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    /// Install or remove the launcher entry. A failed launcher-cache refresh
    /// leaves the change in place, so it is a warning that stays on screen.
    #[cfg(target_os = "linux")]
    fn run_desktop_entry(&mut self, install: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::platform::desktop_entry::run(install) })
                .await;
            let _ = cx.update(|window, cx| {
                let note = match result {
                    Ok(outcome) => {
                        let text = crate::shared::language::text(cx, outcome.key);
                        match outcome.refresh_error {
                            None => Notification::success(text),
                            Some(error) => Notification::warning(
                                crate::shared::language::text(
                                    cx,
                                    "palette.desktop_entry.refresh_failed",
                                )
                                .replacen("{}", &text, 1)
                                .replacen("{}", &error, 1),
                            )
                            .autohide(false),
                        }
                    }
                    Err(message) => Notification::error(message),
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    /// Play an effort level's surge over the window; another change
    /// restarts it at the new level.
    pub(super) fn play_surge(
        &mut self,
        level: crate::shared::surge::Level,
        cx: &mut Context<Self>,
    ) {
        self.surge_runs += 1;
        let run = self.surge_runs;
        self.surge = Some((run, std::time::Instant::now(), level));
        self._surge_end = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(level.duration()).await;
            let _ = this.update(cx, |this, cx| {
                if this.surge.is_some_and(|(playing, _, _)| playing == run) {
                    this.surge = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// The Agents window of `session` (else the active one), on `tab`.
    fn open_agents_window(
        &mut self,
        tab: AgentsTab,
        session: Option<Entity<SessionView>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = session.or_else(|| self.active_session()) {
            session.update(cx, |s, cx| s.open_agents_panel(tab, cx));
        }
    }

    /// The native screen of a terminal-only Gentle Shell command; `session`
    /// is the agent it concerns (the one that ran it, else the active one).
    pub(super) fn open_screen(
        &mut self,
        screen: Screen,
        session: Option<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(screen, Screen::Changes | Screen::Tower)
            && self.refuse_for_remote(session.as_ref(), window, cx)
        {
            return;
        }
        match screen {
            Screen::Model
            | Screen::Thinking
            | Screen::SessionInfo
            | Screen::PromptHistory
            | Screen::Permission
            | Screen::ReviewMode => {
                if let Some(session) = session.or_else(|| self.active_session()) {
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                    }
                    session.update(cx, |s, cx| match screen {
                        Screen::Model => s.set_model_picker(true, window, cx),
                        Screen::Thinking => s.open_effort_picker(window, cx),
                        Screen::PromptHistory => s.open_history_picker(window, cx),
                        Screen::Permission => s.open_permission_picker(window, cx),
                        Screen::ReviewMode => s.open_review_picker(window, cx),
                        _ => s.open_session_info(window, cx),
                    });
                }
            }
            Screen::Settings
            | Screen::Resume
            | Screen::Login
            | Screen::Logout
            | Screen::Persona
            | Screen::Status => {
                if let Some(session) = session {
                    // These screens concern the active agent. Reveal the
                    // originating pane before opening one.
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                    }
                    if self.active_session().as_ref() != Some(&session) {
                        session.update(cx, |s, cx| {
                            s.note(language::text(cx, "workspace.overlay.need_agent_pane"), cx);
                        });
                        return;
                    }
                }
                match screen {
                    Screen::Settings => self.open_settings(window, cx),
                    Screen::Status => {
                        if let Some(session) = self.active_session()
                            && session
                                .read(cx)
                                .read_support(pi_rpc::desktop_rpc::DesktopMethod::GetStatus)
                                == crate::features::session::ReadSupport::Legacy
                        {
                            self.close_overlay(window, cx);
                            session.update(cx, |session, cx| {
                                session.run_registered_extension("gentle:status", cx)
                            });
                        } else {
                            self.open_settings(window, cx);
                        }
                    }
                    Screen::Persona => {
                        self.open_settings(window, cx);
                        if let Some((Overlay::Settings(view), _)) = &self.overlay {
                            view.update(cx, |view, cx| view.show_persona(cx));
                        }
                    }
                    Screen::Resume => self.open_sessions(window, cx),
                    Screen::Login | Screen::Logout => {
                        // A tab following another machine's session signs
                        // in there, on that machine's credentials.
                        if let Some(machine) = self.active_machine(cx) {
                            let logout = Some(screen == Screen::Logout);
                            let view = cx
                                .new(|cx| ProvidersView::for_machine(machine, logout, window, cx));
                            self.attach_providers(view, window, cx);
                        } else if let Some(session) = self.active_session() {
                            let agent = session.read(cx);
                            let cwd = agent.cwd().clone();
                            let backend = agent.credential_backend();
                            let view = cx.new(|cx| {
                                ProvidersView::for_command(
                                    cwd,
                                    backend,
                                    screen == Screen::Logout,
                                    window,
                                    cx,
                                )
                            });
                            self.attach_providers(view, window, cx);
                        }
                    }
                    _ => unreachable!(),
                }
            }
            Screen::Fork => {
                if let Some(session) = session.or_else(|| self.active_session()) {
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                        self.open_fork(session, window, cx);
                    } else {
                        // Fork completion needs a workspace pane to restore the original session.
                        session.update(cx, |s, cx| {
                            s.note(language::text(cx, "workspace.overlay.need_agent_pane"), cx);
                        });
                    }
                }
            }
            Screen::Hotkeys => {
                self.open_settings(window, cx);
                if let Some((Overlay::Settings(view), _)) = &self.overlay {
                    view.update(cx, |view, cx| view.show_hotkeys(cx));
                }
            }
            Screen::Changelog => {
                self.open_settings(window, cx);
                if let Some((Overlay::Settings(view), _)) = &self.overlay {
                    view.update(cx, |view, cx| view.show_changelog(cx));
                }
            }
            Screen::Bug => self.open_bug_report("", window, cx),
            Screen::Music => self.open_music("", window, cx),
            Screen::Usage => self.open_usage(window, cx),
            Screen::Stats => {
                self.open_usage(window, cx);
                if let Some((Overlay::Usage(view), _)) = &self.overlay {
                    view.update(cx, |view, cx| view.show_stats(cx));
                }
            }
            Screen::Agents => self.open_agents_window(AgentsTab::Agents, session, cx),
            // Background jobs are the Jobs tab of the Agents window.
            Screen::Jobs => self.open_agents_window(AgentsTab::Jobs, session, cx),
            Screen::Profiles => self.open_profiles(window, cx),
            Screen::Palette => {
                self.close_overlay(window, cx);
                self.open_palette(Category::Commands, window, cx);
            }
            Screen::Changes => {
                let cwd = match &session {
                    Some(session) => session.read(cx).cwd().clone(),
                    None => self.active_cwd(cx),
                };
                if !self.focus_open_review(&cwd, window, cx) {
                    self.close_overlay(window, cx);
                    self.open_review(cwd, window, cx);
                }
            }
            Screen::Tower => {
                self.close_overlay(window, cx);
                let open = self
                    .panes
                    .iter()
                    .find(|(_, pane)| pane.item.kind == PaneKind::Tower)
                    .map(|(id, _)| *id);
                if let Some(id) = open {
                    self.reveal_pane(id, window, cx);
                } else {
                    let cwd =
                        session.map_or_else(|| self.active_cwd(cx), |s| s.read(cx).cwd().clone());
                    self.open_tab(PaneKind::Tower, cwd, None, None, window, cx);
                }
            }
        }
    }

    /// Reuse the title-bar player, or its existing installation settings.
    pub(super) fn open_music(&mut self, args: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.music.read(cx).available() {
            self.open_settings(window, cx);
            if let Some((Overlay::Settings(view), _)) = &self.overlay {
                view.update(cx, |view, cx| view.show_music(cx));
            }
            return;
        }
        self.close_overlay(window, cx);
        self.music.update(cx, |music, cx| {
            music.set_open(true, window, cx);
            music.run_command(args, cx);
        });
        cx.notify();
    }

    /// Gentle Tower in a tab of its own, so it spans the whole window: the
    /// one already open, wherever it is, else a new tab.
    pub(super) fn open_tower(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_screen(Screen::Tower, None, window, cx);
    }

    /// Whether `cwd`'s review is already the overlay (a repeated click, or
    /// clicks queued while it opened); if so it is focused and kept instead
    /// of being rebuilt with its git reads started again.
    fn focus_open_review(&self, cwd: &PathBuf, window: &mut Window, cx: &mut App) -> bool {
        let Some((Overlay::Review(view), _)) = &self.overlay else {
            return false;
        };
        if view.read(cx).opened() != cwd {
            return false;
        }
        view.focus_handle(cx).focus(window, cx);
        true
    }

    /// Whether the overlay is a Review that fills the window.
    pub(super) fn review_maximized(&self, cx: &App) -> bool {
        matches!(&self.overlay, Some((Overlay::Review(view), _)) if view.read(cx).maximized())
    }

    /// The review screen of the repository `cwd` is in, as a modal over the
    /// window (Esc closes it).
    pub(super) fn open_review(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_review_at(cwd, None, window, cx);
    }

    /// [`Self::open_review`] with `select`'s diff shown first when given.
    pub(super) fn open_review_at(
        &mut self,
        cwd: PathBuf,
        select: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| ReviewView::new(cwd, select, window, cx));
        // Live: closing the agent's tab while reviewing turns Send off.
        let (workspace, agent_open) = (cx.entity(), self.active_session().is_some());
        view.update(cx, |review, cx| {
            review.follow_agent(
                &workspace,
                agent_open,
                |ws: &Workspace| ws.active_session().is_some(),
                cx,
            )
        });
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, review, event: &ReviewEvent, window, cx| match event {
                ReviewEvent::Close => this.close_overlay(window, cx),
                ReviewEvent::SendNotes(send) => {
                    this.send_review_notes(review.clone(), send.clone(), window, cx)
                }
                // Opened like the Files sidebar opens it, once the review
                // is out of the way.
                ReviewEvent::OpenFile(path, line) => {
                    let cwd = review.read(cx).opened().clone();
                    this.close_overlay(window, cx);
                    match line {
                        // The diff's ✎: closing the editor reopens the review.
                        Some(line) => {
                            let back = diff_return::ReturnTo::Review {
                                cwd,
                                path: path.clone(),
                            };
                            this.open_editor_from_diff(path.clone(), *line, back, window, cx);
                        }
                        None => this.open_file_at(path.clone(), None, window, cx),
                    }
                }
            },
        );
        self.show_overlay(Overlay::Review(view), subscription, window, cx);
    }

    /// The review's Send or Insert: the active agent gets the notes when it
    /// works in the review's repository; else the reviewer is asked which
    /// agent should.
    fn send_review_notes(
        &mut self,
        review: Entity<ReviewView>,
        send: NotesToSend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = Self::partial_send_title(&send, cx) else {
            self.route_review_notes(review, send, window, cx);
            return;
        };
        // The cap left notes out: say so before anything goes.
        let ok = language::text(cx, "review_notes.send.partial_ok");
        let cancel = language::text(cx, "review_notes.send.cancel");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, review, send) = (this.clone(), review.clone(), send.clone());
            alert
                .title(title.clone())
                .ok_text(ok.clone())
                .cancel_text(cancel.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.route_review_notes(review.clone(), send.clone(), window, cx)
                    });
                    true
                })
        });
    }

    /// Pick the agent for `send` (asking when it is not clear) and hand over.
    fn route_review_notes(
        &mut self,
        review: Entity<ReviewView>,
        send: NotesToSend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.active_session() else {
            let text = language::text(cx, "review_notes.send.no_agent");
            review.update(cx, |review, cx| review.say(text, cx));
            return;
        };
        let cwd = active.read(cx).cwd().clone();
        let remote = active.read(cx).is_remote();
        match review::target(Some(&cwd), remote, &send.root) {
            Target::NoAgent => {}
            Target::Use => self.hand_over_notes(&review, &send, &active, window, cx),
            Target::Ask => {
                // An agent that works in the repository is offered first.
                let mut ids: Vec<_> = self.panes.keys().copied().collect();
                ids.sort();
                let inside = ids.into_iter().find_map(|id| {
                    let session = self.panes.get(&id)?.session.clone()?;
                    let local = !session.read(cx).is_remote();
                    (local && review::inside(session.read(cx).cwd(), &send.root)).then_some(session)
                });
                self.ask_notes_target(review, send, inside.unwrap_or(active), window, cx);
            }
        }
    }

    /// "Which agent should get the notes?": OK sends to `session`.
    fn ask_notes_target(
        &mut self,
        review: Entity<ReviewView>,
        send: NotesToSend,
        session: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = session
            .read(cx)
            .cwd()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = language::text(cx, "review_notes.send.pick");
        let ok = language::text(cx, "review_notes.send.use").replace("{folder}", &folder);
        let cancel = language::text(cx, "review_notes.send.cancel");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, review, send, session) =
                (this.clone(), review.clone(), send.clone(), session.clone());
            alert
                .title(title.clone())
                .ok_text(ok.clone())
                .cancel_text(cancel.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.hand_over_notes(&review, &send, &session, window, cx)
                    });
                    true
                })
        });
    }

    /// "Only {fit} of {total} notes fit in one message. Send those {fit}?",
    /// when the cap left notes out of `send`.
    fn partial_send_title(send: &NotesToSend, cx: &App) -> Option<String> {
        (send.ids.len() < send.total).then(|| {
            language::text(cx, "review_notes.send.partial")
                .replace("{fit}", &send.ids.len().to_string())
                .replace("{total}", &send.total.to_string())
        })
    }

    /// Give `session` the notes' prompt. Send: once it takes it the notes are
    /// marked sent. Insert: it is typed into the composer and the notes stay
    /// Drafts until the user sends a prompt carrying it ([`Self::watch_inserted`]).
    fn hand_over_notes(
        &mut self,
        review: &Entity<ReviewView>,
        send: &NotesToSend,
        session: &Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handed = match send.mode {
            SendMode::Send => {
                session.update(cx, |session, cx| session.run_prompt(send.text.clone(), cx))
            }
            SendMode::Insert => {
                self.insert_into_session(session, &send.text, window, cx);
                self.watch_inserted(review, send, session, cx);
                return;
            }
        };
        if !review::deliver(review, send, handed, cx) {
            let text = language::text(cx, "review_notes.send.refused");
            review.update(cx, |review, cx| review.say(text, cx));
        }
    }

    /// The notes' prompt sits in `session`'s composer: mark the notes sent
    /// when that tab sends a prompt that carries it (edited or not), and not
    /// if the text is deleted or never sent.
    fn watch_inserted(
        &mut self,
        review: &Entity<ReviewView>,
        send: &NotesToSend,
        session: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) {
        review.update(cx, |review, cx| review.notes_inserted(send, cx));
        // The prompt's first line names the repository and the batch.
        let key = send.text.lines().next().unwrap_or_default().to_string();
        if key.is_empty() {
            return;
        }
        // One watch per tab (a new Insert replaces it, observers included).
        // It ends when that prompt is sent, and when the composer no longer
        // holds the text: a later prompt is not the notes'.
        let composer = session.read(cx).composer();
        let (review, send) = (review.clone(), send.clone());
        let weak = session.downgrade();
        let settle = {
            let key = key.clone();
            move |cx: &mut App| {
                let Some(session) = weak.upgrade() else {
                    return;
                };
                if session.update(cx, |session, _| session.take_sent_watch(&key)) {
                    review.update(cx, |review, cx| review.notes_sent(&send, cx));
                } else if !session.read(cx).composer().read(cx).value().contains(&key) {
                    session.update(cx, |session, _| session.release_watch());
                }
            }
        };
        let on_session = settle.clone();
        let on_composer = settle;
        let subscriptions = vec![
            cx.observe(session, move |_, _, cx| on_session(cx)),
            cx.observe(&composer, move |_, _, cx| on_composer(cx)),
        ];
        session.update(cx, |session, _| session.watch_prompt(key, subscriptions));
    }

    /// The window's active agent tab (`active_session`) is the one the
    /// sessions screen asks to list and switch, when its Gentle Shell offers
    /// it; its backend is started (probe included) first. The screen browses
    /// that agent's folder, else the workspace's root: not the focused
    /// pane's own folder (a file's, a terminal's), where no conversation of
    /// the project was recorded. A tab following another machine's session
    /// browses that session's folder there, as its machine listed it
    /// (nothing when it didn't), through its Shell only: no file of this
    /// computer is its conversation.
    pub(super) fn open_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_active_session(window, cx);
        let session = self.active_session();
        let remote = session
            .as_ref()
            .and_then(|t| t.read(cx).remote_session().cloned());
        let (cwd, current) = match (&session, remote) {
            (Some(_), Some(at)) => (
                crate::features::remote::session_cwd(&at, cx).unwrap_or_default(),
                None,
            ),
            (Some(t), None) => (t.read(cx).cwd().clone(), t.read(cx).session_file()),
            (None, _) => (self.root(), None),
        };
        let open_tabs = self.open_conversations(cx);
        let view = cx.new(|cx| SessionsView::new(cwd, current, session, open_tabs, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &SessionsEvent, window, cx| match event {
                SessionsEvent::Close => this.close_overlay(window, cx),
                SessionsEvent::NewSession => {
                    this.close_overlay(window, cx);
                    if let Some(tab) = this.active_session() {
                        tab.update(cx, |s, cx| s.new_session(window, cx));
                    }
                }
                // The agent in the conversation's folder switches to it;
                // with none there (another project's, or the only agent was
                // closed) it opens in a new agent tab.
                SessionsEvent::Open { path, cwd } => {
                    this.close_overlay(window, cx);
                    let path = path.clone();
                    match this
                        .active_session()
                        .filter(|tab| tab.read(cx).cwd() == cwd)
                    {
                        Some(tab) => tab.update(cx, |s, cx| s.open_session(path, cx)),
                        None => this.open_tab(
                            PaneKind::Agent,
                            cwd.clone(),
                            None,
                            Some(path),
                            window,
                            cx,
                        ),
                    }
                }
                SessionsEvent::Renamed { files, name } => this.show_renamed(files, name, cx),
            },
        );
        self.show_overlay(Overlay::Sessions(view), subscription, window, cx);
    }

    /// Every conversation a tab of this window shows, in every workspace:
    /// built panes with their agent (a canvas keeps its floating agent's
    /// file), and the saved panes of tabs not built yet.
    fn open_conversations(&self, cx: &App) -> Vec<OpenTab> {
        let mut open: Vec<OpenTab> = self
            .panes
            .values()
            .filter_map(|pane| match &pane.session {
                Some(session) => session.read(cx).session_file().map(|file| OpenTab {
                    file,
                    session: Some(session.clone()),
                }),
                None => pane.session_file.clone().map(|file| OpenTab {
                    file,
                    session: None,
                }),
            })
            .collect();
        for tab in self.spaces.iter().flat_map(|space| &space.tabs) {
            if let Some(saved) = tab.state.unbuilt() {
                open.extend(saved.layout.leaves().into_iter().filter_map(|pane| {
                    pane.session.map(|file| OpenTab {
                        file,
                        session: None,
                    })
                }));
            }
        }
        open
    }

    /// The Sessions screen named a conversation in its file: the tabs that
    /// show it without running it take that name (built ones at once, saved
    /// ones on their tab until built).
    fn show_renamed(&mut self, files: &[PathBuf], name: &str, cx: &mut Context<Self>) {
        for session in self.sessions() {
            let shown = session
                .read(cx)
                .session_file()
                .is_some_and(|file| files.contains(&file));
            if shown {
                session.update(cx, |s, cx| s.renamed_on_disk(name.to_string(), cx));
            }
        }
        for tab in self.spaces.iter_mut().flat_map(|space| &mut space.tabs) {
            if let TabState::Unbuilt(saved) = &mut tab.state
                && let Some(layout) = saved.layout.filter_map(&mut |pane| {
                    let mut pane = pane.clone();
                    if pane
                        .session
                        .as_ref()
                        .is_some_and(|file| files.contains(file))
                    {
                        pane.title = Some(name.to_string());
                    }
                    Some(pane)
                })
            {
                saved.layout = layout;
            }
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn open_fork(
        &mut self,
        session: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| ForkView::new(session, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, _: &ForkEvent, window, cx| {
            this.close_overlay(window, cx)
        });
        self.overlay = Some((Overlay::Fork(view.clone()), subscription));
        view.update(cx, |view, cx| view.load(cx));
        cx.notify();
    }

    pub(super) fn open_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_active_session(window, cx);
        let cwd = self.active_cwd(cx);
        let models = self
            .active_session()
            .map(|t| t.read(cx).model_choices())
            .unwrap_or_default()
            .into_iter()
            .map(|(provider, id, name, reasoning)| ModelChoice {
                provider,
                id,
                name,
                reasoning,
            })
            .collect();
        let session = self.active_session();
        let view = cx.new(|cx| ProfilesView::new(cwd, models, session, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event: &ProfilesEvent, window, cx| {
            let tab = this.active_session();
            match event {
                ProfilesEvent::Close => this.close_overlay(window, cx),
                ProfilesEvent::Changed => {}
                // The tab's machine's Sign in, or this computer's.
                ProfilesEvent::SignIn => this.open_providers(window, cx),
                ProfilesEvent::RunCommand(text) => {
                    if let Some(tab) = tab {
                        let text = text.clone();
                        tab.update(cx, |s, cx| s.run_prompt(text, cx));
                    }
                }
                // Read from this computer's files by Make default: never for
                // another machine's session.
                ProfilesEvent::SwitchOrchestrator { model, thinking } => {
                    if let Some(tab) = tab.filter(|tab| !tab.read(cx).is_remote()) {
                        let ((provider, id), thinking) = (model.clone(), thinking.clone());
                        tab.update(cx, |s, cx| {
                            s.send_command(serde_json::json!({"type": "set_model", "provider": provider, "modelId": id}), cx);
                            if let Some(level) = thinking {
                                s.send_command(serde_json::json!({"type": "set_thinking_level", "level": level}), cx);
                            }
                        });
                    }
                }
                ProfilesEvent::UseInSession { profile, model, thinking } => {
                    if let Some(tab) = tab {
                        let (profile, model, thinking) = (profile.clone(), model.clone(), thinking.clone());
                        let note = format!(
                            "{} \u{201c}{profile}\u{201d} {}",
                            language::text(cx, "workspace.overlay.profile_applied.prefix"),
                            language::text(cx, "workspace.overlay.profile_applied.suffix")
                        );
                        tab.update(cx, |s, cx| {
                            s.note(note, cx);
                            s.set_session_profile(Some(profile), cx);
                            if let Some((provider, id)) = model {
                                s.send_command(serde_json::json!({"type": "set_model", "provider": provider, "modelId": id}), cx);
                            }
                            if let Some(level) = thinking {
                                s.send_command(serde_json::json!({"type": "set_thinking_level", "level": level}), cx);
                            }
                        });
                    }
                }
            }
        });
        self.show_overlay(Overlay::Profiles(view), subscription, window, cx);
    }

    /// Configuration on its Updates page, for the title-bar update pill.
    pub(super) fn open_app_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_updates(cx));
        }
    }

    /// Configuration's update status is asked of the window's active agent
    /// tab when its Gentle Shell reports it.
    pub(super) fn open_bug_report(
        &mut self,
        hint: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_bug_report(hint, window, cx));
        }
    }

    /// Configuration on Where agents run.
    pub(super) fn open_runs_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_runs_on(cx));
        }
    }

    /// Configuration on Remote access.
    pub(super) fn open_remote_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_remote_access(cx));
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_active_session(window, cx);
        let cwd = self.active_cwd(cx);
        let session = self.active_session();
        let workspace = cx.entity();
        let view = cx.new(|cx| SettingsView::new(cwd, workspace, self, session, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::Close => this.close_overlay(window, cx),
                SettingsEvent::PresentationChanged(profiles) => {
                    this.apply_presentation(profiles.clone(), window, cx)
                }
                SettingsEvent::OpenProfiles => this.open_profiles(window, cx),
                SettingsEvent::OpenPersonaPicker => {
                    this.close_overlay(window, cx);
                    if let Some(session) = this.active_session() {
                        session.update(cx, |session, cx| {
                            session.run_registered_extension("gentle:persona", cx)
                        });
                    }
                }
                SettingsEvent::OpenKeymap => this.open_keymap_file(window, cx),
                SettingsEvent::ReloadKeymap => this.reload_keymap(window, cx),
                SettingsEvent::Changed => {
                    for tab in this.sessions() {
                        tab.update(cx, |session, cx| session.reload_models(window, cx));
                    }
                }
                SettingsEvent::DevicesChanged(prefs) => {
                    let prefs = *prefs;
                    crate::features::devices::hub(cx)
                        .update(cx, |hub, cx| hub.set_prefs(prefs, cx));
                    pi_rpc::set_system_prompt(crate::features::devices::agent_instructions(prefs));
                    if !prefs.enabled {
                        this.devices.update(cx, |panel, cx| panel.hide(cx));
                    }
                    cx.notify();
                }
                SettingsEvent::MusicChanged => {
                    this.music.update(cx, |music, cx| music.refresh(cx));
                }
                SettingsEvent::BackendUpdated => {
                    for tab in this.sessions() {
                        tab.update(cx, |session, cx| session.restart_for_update(window, cx));
                    }
                }
                SettingsEvent::Setup(event) => {
                    let usable = view.read(cx).setup_usable(cx);
                    this.on_setup_event(event, usable, window, cx);
                }
                SettingsEvent::ShellCommand(text) => {
                    let view = view.downgrade();
                    let report = move |result: Result<(), String>, cx: &mut App| {
                        let _ = view.update(cx, |view, cx| view.shell_done(result, cx));
                    };
                    match this.active_session() {
                        Some(session) => session.update(cx, |session, cx| {
                            session.run_extension_command(text.clone(), cx, report)
                        }),
                        None => report(
                            Err(language::text(
                                cx,
                                "workspace.overlay.need_agent_tab_setting",
                            )),
                            cx,
                        ),
                    }
                }
            },
        );
        self.show_overlay(Overlay::Settings(view), subscription, window, cx);
    }

    /// Where an open agent tab found the docs skill, if any did.
    pub(super) fn docs_skill_dir(&self, cx: &App) -> Option<PathBuf> {
        self.active_session()
            .into_iter()
            .chain(self.sessions())
            .find_map(|s| s.read(cx).skill_dir(crate::features::docs::SKILL))
    }

    pub(super) fn open_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root();
        let skill = self.docs_skill_dir(cx);
        let view = cx.new(|cx| DocsView::new(root.clone(), skill, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &DocsEvent, window, cx| match event {
                DocsEvent::Close => this.close_overlay(window, cx),
                DocsEvent::Run(prompt) => {
                    this.close_overlay(window, cx);
                    this.open_tab(
                        PaneKind::Agent,
                        root.clone(),
                        Some(prompt.clone()),
                        None,
                        window,
                        cx,
                    );
                }
                DocsEvent::Open(path) => {
                    this.close_overlay(window, cx);
                    this.open_file(path.clone(), window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Docs(view), subscription, window, cx);
    }

    /// The Memory screen for the agent's project, or on `target`'s project and
    /// memory (a session's Engram status). For an agent following another
    /// machine's session, or with a diff or file of another machine focused,
    /// that machine's Engram, when its server reads it; otherwise it says
    /// why not.
    pub(super) fn open_memory(
        &mut self,
        source: Option<&Entity<SessionView>>,
        target: gentle_core::engram::MemoryTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = source.is_none().then(|| self.focused_remote_memory(cx));
        let folder = match (focused.flatten(), self.remote_at(source, cx)) {
            (Some(folder), _) => folder,
            (None, Some(at)) => match crate::features::remote::engram_folder(&at, cx) {
                Some(folder) => folder,
                None => {
                    self.refuse_for_remote(source, window, cx);
                    return;
                }
            },
            (None, None) => match source.is_none().then(|| self.focused_remote_git(cx)) {
                // A diff or file of a machine whose server doesn't read its
                // Engram: this computer's isn't that machine's.
                Some(Some(Ok(folder))) => {
                    let machine = folder.machine().map_or("", |machine| machine.name());
                    let reason = crate::features::remote::here_only(machine, cx);
                    window.push_notification(Notification::info(reason), cx);
                    return;
                }
                _ => crate::features::git::Folder::here(
                    source.map_or_else(|| self.active_cwd(cx), |s| s.read(cx).cwd().clone()),
                ),
            },
        };
        let view = cx.new(|cx| MemoryView::new(folder, target, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &MemoryEvent, window, cx| match event {
                MemoryEvent::Close => this.close_overlay(window, cx),
            },
        );
        self.show_overlay(Overlay::Memory(view), subscription, window, cx);
    }

    pub(super) fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The Subscription tab reads through the active agent's RPC slice, so
        // its backend must be started (probe included) before it is opened.
        self.start_active_session(window, cx);
        let session = self.active_session();
        let view = cx.new(|cx| UsageView::new(window, cx, session));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &UsageEvent, window, cx| match event {
                UsageEvent::Close => this.close_overlay(window, cx),
            },
        );
        self.show_overlay(Overlay::Usage(view), subscription, window, cx);
    }

    /// The Sign in screen for the active agent: another machine's, when it
    /// follows one of its sessions, else this computer's.
    pub(super) fn open_providers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_machine(cx) {
            Some(machine) => {
                let view = cx.new(|cx| ProvidersView::for_machine(machine, None, window, cx));
                self.attach_providers(view, window, cx);
            }
            None => self.open_providers_here(window, cx),
        }
    }

    /// This computer's Sign in screen.
    fn open_providers_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.active_cwd(cx);
        let view = cx.new(|cx| ProvidersView::new(cwd, window, cx));
        self.attach_providers(view, window, cx);
    }

    /// The other machine the active agent runs on, when it follows one of
    /// its sessions: its credentials are that machine's. This machine's own
    /// server's sessions use this computer's.
    fn active_machine(&self, cx: &App) -> Option<crate::features::providers::OnMachine> {
        let session = self.active_session()?;
        let at = session.read(cx).remote_session()?;
        (at.machine != gentle_core::remote_machines::THIS_MACHINE).then(|| {
            crate::features::providers::OnMachine {
                fingerprint: at.machine.clone(),
                name: at.machine_name.clone(),
            }
        })
    }

    fn attach_providers(
        &mut self,
        view: Entity<ProvidersView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ProvidersEvent, window, cx| match event {
                ProvidersEvent::Close => {
                    this.close_overlay(window, cx);
                    // Signed in from the welcome screen: back to its sequence.
                    if let Some(view) = this.resume_welcome.take() {
                        this.attach_welcome(view, window, cx);
                    }
                }
                // A change here reloads every tab, as before; one on
                // another machine only the tabs following its sessions,
                // which ask their agent there (`reload_credentials`).
                ProvidersEvent::Changed(machine) => {
                    for tab in this.sessions() {
                        let on = tab.read(cx).remote_session().map(|at| at.machine.clone());
                        if machine.is_none() || on == *machine {
                            tab.update(cx, |session, cx| session.reload_credentials(window, cx));
                        }
                    }
                }
                ProvidersEvent::MachineTerminal(open) => {
                    this.close_overlay(window, cx);
                    this.on_open_machine_terminal(open, window, cx);
                }
                ProvidersEvent::Terminal(cwd, command) => {
                    this.close_overlay(window, cx);
                    this.open_setup_terminal(cwd.clone(), command.clone(), window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Providers(view), subscription, window, cx);
    }

    /// The onboarding screen; `probe` is a look at the machine already taken.
    pub(super) fn open_onboarding(
        &mut self,
        probe: Option<Probe>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| OnboardingView::new(probe, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &OnboardingEvent, window, cx| {
                let usable = view.read(cx).usable();
                this.on_setup_event(event, usable, window, cx);
            },
        );
        self.show_overlay(Overlay::Onboarding(view), subscription, window, cx);
    }

    /// The first-run welcome screen; `probe` is a look at the machine already
    /// taken. ⌘K → "Welcome screen" shows it again.
    pub(super) fn open_welcome(
        &mut self,
        probe: Option<Probe>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resume_welcome = None;
        let view = cx.new(|cx| WelcomeView::new(probe, cx));
        self.attach_welcome(view, window, cx);
    }

    /// Show `view` (new, or back from Providers) and route its events.
    pub(super) fn attach_welcome(
        &mut self,
        view: Entity<WelcomeView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &WelcomeEvent, window, cx| match event {
                // First run has no workspace yet: the explorer follows.
                WelcomeEvent::Close => {
                    this.close_overlay(window, cx);
                    this.ask_for_workspace(window, cx);
                }
                // Providers takes the window; closing it returns to the welcome.
                WelcomeEvent::Setup(OnboardingEvent::SignIn) => {
                    this.resume_welcome = Some(view.clone());
                    this.close_overlay(window, cx);
                    this.open_providers_here(window, cx);
                }
                WelcomeEvent::Setup(event) => {
                    let usable = view.read(cx).usable(cx);
                    this.on_setup_event(event, usable, window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Welcome(view), subscription, window, cx);
    }

    /// An action from the setup checklist, on the onboarding screen or in
    /// Configuration (which is closed first, like the screen, when the action
    /// moves elsewhere). `usable`: gentle-shell can start as of its last look.
    pub(super) fn on_setup_event(
        &mut self,
        event: &OnboardingEvent,
        usable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            OnboardingEvent::Close => self.close_overlay(window, cx),
            OnboardingEvent::Installed => {
                if usable {
                    self.retry_failed_sessions(window, cx);
                }
            }
            // Setting up this computer: its own sign-ins, whatever tab is shown.
            OnboardingEvent::SignIn => {
                self.close_overlay(window, cx);
                self.open_providers_here(window, cx);
            }
            OnboardingEvent::Terminal(command) => {
                self.close_overlay(window, cx);
                let home = dirs::home_dir().unwrap_or_else(|| self.active_cwd(cx));
                self.open_setup_terminal(home, command.clone(), window, cx);
            }
        }
    }

    /// A terminal tab in `cwd` (where its agents run) with `command` typed at
    /// the prompt for the user to run (it may ask for a password); the
    /// clipboard holds it when the terminal can't take it.
    pub(super) fn open_setup_terminal(
        &mut self,
        cwd: PathBuf,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.new_pane(PaneKind::Terminal, cwd, None, None, window, cx) else {
            cx.write_to_clipboard(ClipboardItem::new_string(command));
            window.push_notification(
                Notification::info(language::text(cx, "workspace.setup.clipboard_run")),
                cx,
            );
            return;
        };
        self.push_pane_tab(pane, window, cx);
        let terminal = self.panes.get(&pane).and_then(|p| {
            p.item
                .view
                .clone()
                .downcast::<crate::features::terminal::TerminalView>()
                .ok()
        });
        let note = match terminal {
            Some(terminal) => {
                terminal.update(cx, |terminal, cx| terminal.type_when_ready(command, cx));
                language::text(cx, "workspace.setup.typed")
            }
            None => {
                cx.write_to_clipboard(ClipboardItem::new_string(command));
                language::text(cx, "workspace.setup.clipboard_paste")
            }
        };
        window.push_notification(Notification::info(note), cx);
    }

    /// Start again every agent tab whose backend could not start (onboarding
    /// just made gentle-shell available).
    pub(super) fn retry_failed_sessions(&self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in self.sessions() {
            tab.update(cx, |session, cx| session.retry_start(window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui_kit::{
        AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
        KeyBinding, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext,
        Window, WindowOptions, div, px,
    };

    use gentle_core::commands::Screen;

    use super::super::tab_panel::tests::with_workspace;
    use super::{CloseOverlay, Overlay, PaletteAction, PaneKind, SavedPane, Space, Workspace};
    use gpui_kit::component::WindowExt as _;

    /// A review of `root` with two draft notes kept in a temp data dir.
    fn review_with_notes(
        root: &std::path::Path,
        data: &std::path::Path,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> (
        Entity<crate::features::review::ReviewView>,
        Entity<crate::features::review::ReviewNotes>,
    ) {
        use crate::features::review::{NewNote, ReviewNotes, ReviewView};
        use gentle_core::review_notes::Side;
        crate::features::review::set_kinds(
            gentle_core::review_notes::default_kinds(["Problem", "Suggestion", "Question", "Nit"]),
            None,
            cx,
        )
        .unwrap();
        let notes = ReviewNotes::for_root_in(root, Some(data.to_path_buf()), cx);
        for text in ["first", "second"] {
            notes.update(cx, |notes, cx| {
                notes.add(
                    NewNote {
                        path: None,
                        side: Side::Modified,
                        lines: None,
                        kind: "Problem".into(),
                        text: text.into(),
                        source: None,
                    },
                    cx,
                );
            });
        }
        let (root, model) = (root.to_path_buf(), notes.clone());
        let review = cx.new(|cx| ReviewView::with_notes_for_test(root, model, window, cx));
        (review, notes)
    }

    fn statuses(
        notes: &Entity<crate::features::review::ReviewNotes>,
        cx: &gpui_kit::App,
    ) -> Vec<gentle_core::review_notes::Status> {
        notes.read(cx).notes().iter().map(|n| n.status).collect()
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    /// S6: Insert types the prompt exactly into the active agent's composer
    /// (spaced from what was there) and leaves the notes Drafts (CR-53; they
    /// were marked Sent at insertion before); Send hands the prompt to the
    /// agent and marks them Sent{batch}.
    #[gpui::test]
    fn insert_and_send_hand_the_notes_to_the_agent_in_the_repository(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("send-ws"), temp("send-ws-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            // Insert: after what was typed, with a space between.
            let composer = session.read(cx).composer();
            composer.update(cx, |state, cx| state.insert("look at this:", window, cx));
            let insert = review
                .read(cx)
                .prepare_send(SendMode::Insert, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), insert.clone(), window, cx);
            assert_eq!(
                composer.read(cx).value().to_string(),
                format!("look at this: {} ", insert.text)
            );
            // Nothing reached the agent yet: they wait (CR-53).
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            assert!(
                review.read(cx).prepare_send(SendMode::Send, cx).is_some(),
                "still waiting until the prompt is sent"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// CR-53: the inserted notes become Sent{batch} only when the composer's
    /// prompt (edited or not) is sent; the text being deleted or never sent
    /// leaves them Drafts. The sends happen outside `with_workspace`'s one
    /// update, so the window's observers run in between.
    #[gpui::test]
    fn inserted_notes_are_sent_only_when_that_prompt_is_sent(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("insert-sent"), temp("insert-sent-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        let held = Rc::new(RefCell::new(None));
        let keep = held.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let insert = review
                .read(cx)
                .prepare_send(SendMode::Insert, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), insert.clone(), window, cx);
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            *keep.borrow_mut() = Some((cx.entity(), session, review, notes, insert.text));
        });
        // The window's workspace stays alive: it watches the prompt.
        let (_workspace, session, review, notes, text) = held.borrow_mut().take().unwrap();
        // Another prompt goes out first: the notes are not in it.
        cx.update(|cx| session.update(cx, |s, cx| s.prompt_sent_for_test("something else", cx)));
        cx.update(|cx| {
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
        });
        // The user edited the text around the notes and sent it.
        let edited = format!("please look: {text} thanks");
        cx.update(|cx| session.update(cx, |s, cx| s.prompt_sent_for_test(&edited, cx)));
        cx.update(|cx| {
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
            assert!(
                review.read(cx).said().is_some_and(|t| t.contains("Sent 2")),
                "the rail says they went"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// CR-53: deleting the inserted text leaves the notes Drafts, and a later
    /// send still carries them.
    #[gpui::test]
    fn clearing_the_composer_keeps_the_inserted_notes_as_drafts(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("insert-clear"), temp("insert-clear-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let insert = review
                .read(cx)
                .prepare_send(SendMode::Insert, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), insert, window, cx);
            let composer = session.read(cx).composer();
            composer.update(cx, |state, cx| state.set_value("", window, cx));
            session.update(cx, |s, cx| s.prompt_sent_for_test("unrelated", cx));
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            let send = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("the notes still wait");
            ws.send_review_notes(review.clone(), send, window, cx);
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// CR-53 review: clearing the composer ends the watch, so a later prompt
    /// that happens to start with the same line does not mark the notes sent.
    #[gpui::test]
    fn a_cleared_insert_is_not_marked_sent_by_a_later_prompt(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("insert-stale"), temp("insert-stale-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        let held = Rc::new(RefCell::new(None));
        let keep = held.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let insert = review
                .read(cx)
                .prepare_send(SendMode::Insert, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), insert.clone(), window, cx);
            let composer = session.read(cx).composer();
            *keep.borrow_mut() = Some((cx.entity(), session, composer, notes, insert.text));
        });
        let (_workspace, session, composer, notes, text) = held.borrow_mut().take().unwrap();
        // The text is deleted (the window's observers run), then another
        // prompt that starts with the same line goes out.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    composer.update(cx, |state, cx| state.set_value("", window, cx));
                })
                .unwrap();
        });
        let first = text.lines().next().unwrap().to_string();
        cx.update(|cx| session.update(cx, |s, cx| s.prompt_sent_for_test(&first, cx)));
        cx.update(|cx| {
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// CR-53 review: a second Insert replaces the first watch: one send marks
    /// the notes once.
    #[gpui::test]
    fn two_inserts_keep_one_watch_and_one_send_marks_once(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("insert-twice"), temp("insert-twice-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        let held = Rc::new(RefCell::new(None));
        let keep = held.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let insert = review
                .read(cx)
                .prepare_send(SendMode::Insert, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), insert.clone(), window, cx);
            ws.send_review_notes(review.clone(), insert.clone(), window, cx);
            *keep.borrow_mut() = Some((cx.entity(), session, review, notes, insert.text));
        });
        let (_workspace, session, review, notes, text) = held.borrow_mut().take().unwrap();
        cx.update(|cx| session.update(cx, |s, cx| s.prompt_sent_for_test(&text, cx)));
        cx.update(|cx| {
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
            assert!(
                !session.update(cx, |s, _| s.take_sent_watch(text.lines().next().unwrap())),
                "the watch ended with the send"
            );
            assert!(review.read(cx).said().is_some_and(|t| t.contains("Sent 2")));
        });
        // A later prompt with the same line changes nothing.
        cx.update(|cx| session.update(cx, |s, cx| s.prompt_sent_for_test(&text, cx)));
        cx.update(|cx| {
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// CR-51: an agent tab whose backend is not ready (starting, failed)
    /// takes no prompt, so the notes stay drafts and the rail says so.
    #[gpui::test]
    fn an_agent_without_a_backend_leaves_the_notes_unsent(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("send-nobackend"), temp("send-nobackend-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            session.update(cx, |s, _| s.require_backend_for_test());
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let send = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), send, window, cx);
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            assert_eq!(
                review.read(cx).said(),
                Some("The agent did not take the notes; they stay as drafts.")
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// S6: Send runs the prompt on the agent's session (the same path as a
    /// typed prompt) and marks the notes Sent{batch}.
    #[gpui::test]
    fn send_runs_the_prompt_on_the_agent_and_marks_the_notes(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("send-run"), temp("send-run-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let send = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), send, window, cx);
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// S6: with no agent open nothing is sent or marked, and the review
    /// knows Send is off; an agent working outside the repository is asked
    /// about first: nothing is sent until the reviewer picks.
    #[gpui::test]
    fn no_agent_sends_nothing_and_one_outside_the_repository_is_asked_about(
        cx: &mut TestAppContext,
    ) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (agent_dir, repo, data) = (temp("send-agent"), temp("send-repo"), temp("send-none"));
        let space = Space::new("A".into(), agent_dir.clone());
        let (r, d) = (repo.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let send = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("two notes wait");
            // No agent tab at all.
            assert!(ws.active_session().is_none());
            ws.send_review_notes(review.clone(), send.clone(), window, cx);
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            // An agent in another folder: asked, not sent.
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            assert!(!crate::features::review::inside(
                session.read(cx).cwd(),
                &send.root
            ));
            ws.send_review_notes(review.clone(), send.clone(), window, cx);
            assert_eq!(
                statuses(&notes, cx),
                [Status::Draft, Status::Draft],
                "waiting for the reviewer's answer"
            );
            assert!(window.has_active_dialog(cx), "the reviewer is asked");
            // Picking the agent hands the notes over.
            ws.hand_over_notes(&review, &send, &session, window, cx);
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
        });
        for dir in [&agent_dir, &repo, &data] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// S6: a session that refuses the prompt (a fork is pending) did not take
    /// the notes: they stay drafts and the rail says so.
    #[gpui::test]
    fn a_refusing_agent_leaves_the_notes_unsent_and_says_so(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("send-refuse"), temp("send-refuse-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            session.update(cx, |s, _| s.set_fork_pending_for_test(true));
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let send = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), send.clone(), window, cx);
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            assert_eq!(
                review.read(cx).said(),
                Some("The agent did not take the notes; they stay as drafts.")
            );
            // Once it takes prompts again, the same notes go.
            session.update(cx, |s, _| s.set_fork_pending_for_test(false));
            ws.send_review_notes(review.clone(), send, window, cx);
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Sent { batch: 1 }]
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// S7: when the cap leaves notes out, the reviewer is asked before
    /// anything goes; Cancel sends nothing, Send sends the fitted ones.
    #[gpui::test]
    fn a_partial_send_asks_first_then_sends_only_the_fitted_notes(cx: &mut TestAppContext) {
        use crate::features::review::{NotesToSend, SendMode};
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("send-partial"), temp("send-partial-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let all = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("two notes wait");
            let partial = NotesToSend {
                ids: all.ids[..1].to_vec(),
                ..all
            };
            assert_eq!(
                Workspace::partial_send_title(&partial, cx).as_deref(),
                Some("Only 1 of 2 notes fit in one message. Send those 1?")
            );
            ws.send_review_notes(review.clone(), partial.clone(), window, cx);
            assert!(window.has_active_dialog(cx), "the reviewer is asked first");
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            // Cancel: nothing was sent.
            window.close_dialog(cx);
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            // Send: the fitted note goes, the rest stays a draft.
            ws.route_review_notes(review.clone(), partial, window, cx);
            assert_eq!(
                statuses(&notes, cx),
                [Status::Sent { batch: 1 }, Status::Draft]
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// S6: closing the agent tab while the review is open turns Send and
    /// Insert off; a send attempt with no agent says so instead of nothing.
    #[gpui::test]
    fn closing_the_agent_while_reviewing_turns_send_off(cx: &mut TestAppContext) {
        use crate::features::review::SendMode;
        use gentle_core::review_notes::Status;
        let (root, data) = (temp("send-close"), temp("send-close-data"));
        let space = Space::new("A".into(), root.clone());
        let (r, d) = (root.clone(), data.clone());
        let kept = Rc::new(RefCell::new(None));
        let out = kept.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let (review, notes) = review_with_notes(&r, &d, window, cx);
            let workspace = cx.entity();
            review.update(cx, |review, cx| {
                review.follow_agent(
                    &workspace,
                    true,
                    |ws: &Workspace| ws.active_session().is_some(),
                    cx,
                )
            });
            assert_eq!(review.read(cx).send_blocker_for_test(cx), None);
            let index = ws.space().expect("space").tabs.len() - 1;
            ws.close_tab_now(index, window, cx);
            assert!(ws.active_session().is_none());
            let send = review
                .read(cx)
                .prepare_send(SendMode::Send, cx)
                .expect("two notes wait");
            ws.send_review_notes(review.clone(), send, window, cx);
            assert_eq!(statuses(&notes, cx), [Status::Draft, Status::Draft]);
            assert_eq!(
                review.read(cx).said(),
                Some("Open an agent tab to send notes to it")
            );
            *out.borrow_mut() = Some((review, workspace));
        });
        // (The workspace is kept alive here: the harness drops it otherwise.)
        let (review, _workspace) = kept.borrow().clone().expect("the review");
        // The workspace tells its observers on its next change or frame.
        cx.update(|cx| _workspace.update(cx, |_, cx| cx.notify()));
        cx.update(|cx| {
            assert_eq!(
                review.read(cx).send_blocker_for_test(cx),
                Some("review_notes.send.no_agent")
            );
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// ⌥↵ Insert Path: no agent, nothing is inserted; with one, the text
    /// goes into its composer followed by a space, and the composer is focused.
    #[gpui::test]
    fn insert_into_composer_needs_an_agent_and_types_the_text_with_a_space(
        cx: &mut TestAppContext,
    ) {
        let root = temp("insert-composer");
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            assert!(!ws.insert_into_composer("src/a.rs", window, cx));
            ws.open_workspace_tab(0, PaneKind::Agent, window, cx);
            let session = ws.active_session().expect("an agent tab");
            let composer = session.read(cx).composer();
            assert!(ws.insert_into_composer("src/a.rs", window, cx));
            assert_eq!(composer.read(cx).value().to_string(), "src/a.rs ");
            assert!(gpui_kit::Focusable::focus_handle(composer.read(cx), cx).is_focused(window));
            // After text already typed it is spaced from it.
            assert!(ws.insert_into_composer("b.rs", window, cx));
            assert_eq!(composer.read(cx).value().to_string(), "src/a.rs b.rs ");
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// S24: `/resume` picked in the palette (or routed from an agent's
    /// composer, which emits the same screen) opens the Sessions screen over
    /// the workspace instead of reaching Pi. No agent tab, so no backend
    /// starts: the composer's side is `native_pi_screens_are_visible_and_open_from_the_slash_menu`.
    #[gpui::test]
    fn resume_opens_the_sessions_screen(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-resume-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            assert!(ws.overlay.is_none());
            ws.run_palette_action(PaletteAction::Screen(Screen::Resume), window, cx);
            assert!(matches!(ws.overlay, Some((Overlay::Sessions(_), _))));
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// S4: the Open Review action opens the Review overlay for the folder
    /// `/gentle:changes` (and the composer's ±) would, and a second press
    /// keeps the one that is open.
    #[gpui::test]
    fn the_open_review_action_opens_the_review_like_gentle_changes(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-open-review-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let opened = |ws: &super::Workspace, cx: &gpui::App| match &ws.overlay {
                Some((Overlay::Review(view), _)) => Some(view.read(cx).opened().clone()),
                _ => None,
            };
            assert!(ws.overlay.is_none());
            ws.on_open_review(&super::super::OpenReview, window, cx);
            let by_action = opened(ws, cx);
            assert!(by_action.is_some(), "the action opens the Review overlay");
            ws.close_overlay(window, cx);
            assert!(ws.overlay.is_none());
            ws.run_palette_action(PaletteAction::Screen(Screen::Changes), window, cx);
            assert_eq!(opened(ws, cx), by_action);
            // Pressed again over its own review: it stays, not rebuilt.
            let Some((Overlay::Review(before), _)) = &ws.overlay else {
                panic!("no review")
            };
            let before = before.entity_id();
            ws.on_open_review(&super::super::OpenReview, window, cx);
            let Some((Overlay::Review(after), _)) = &ws.overlay else {
                panic!("no review")
            };
            assert_eq!(after.entity_id(), before);
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// S1/S3/S4: a maximized Review reports it to the window (which then
    /// covers the rails), Esc's close still dismisses it, and no other
    /// overlay is ever reported as maximized.
    #[gpui::test]
    fn only_a_maximized_review_fills_the_window(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-review-max-ws-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        let folder = root.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            ws.open_docs(window, cx);
            assert!(!ws.review_maximized(cx), "Docs keeps its frame");
            ws.open_sessions(window, cx);
            assert!(!ws.review_maximized(cx), "Sessions keeps its frame");
            ws.open_review(folder.clone(), window, cx);
            let Some((Overlay::Review(view), _)) = &ws.overlay else {
                panic!("no review")
            };
            // Not through the button: that would write the real settings.
            view.update(cx, |review, _| review.set_maximized_for_test(true));
            assert!(ws.review_maximized(cx));
            ws.close_overlay(window, cx);
            assert!(ws.overlay.is_none(), "closing works maximized");
            assert!(!ws.review_maximized(cx));
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A screen over the workspace takes the keyboard from the pane beneath
    /// it, so Esc reaches the workspace's CloseOverlay and never an agent's
    /// Abort (or a terminal); closing it gives the keyboard back to the pane.
    /// The explorer keeps its filter, which took the keyboard as it was built.
    #[gpui::test]
    fn an_overlay_takes_the_keyboard_from_the_pane(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-overlay-focus-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Terminal, window, cx);
            let pane = ws.panes[&ws.focused_pane().unwrap()].item.focus.clone();
            assert!(pane.is_focused(window));

            ws.open_docs(window, cx);
            assert!(ws.focus.is_focused(window), "the overlay took the keyboard");

            ws.close_overlay(window, cx);
            assert!(pane.is_focused(window), "closing gave it back to the pane");

            ws.open_explorer(window, cx);
            assert!(!ws.focus.is_focused(window) && !pane.is_focused(window));
            ws.close_overlay(window, cx);

            ws.open_profiles(window, cx);
            assert!(ws.focus.is_focused(window), "Profiles took the keyboard");
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A screen over the workspace and a field that took the keyboard from it
    /// and that the next frame no longer renders, as Profiles' model search
    /// does when its picker closes (and its name field when it is saved): the
    /// node that held the keyboard is gone from the tree.
    struct FieldProbe {
        workspace: Entity<Workspace>,
        field: FocusHandle,
        shown: Rc<Cell<bool>>,
    }

    impl Render for FieldProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.workspace.clone())
                .children(self.shown.get().then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(8.))
                        .h(px(8.))
                        .track_focus(&self.field)
                }))
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    }

    /// A screen's field that took the keyboard can close without rendering
    /// anything focusable in its place, and then nothing in the window has
    /// focus: the screen takes the keyboard back, so Esc still reaches
    /// CloseOverlay instead of doing nothing.
    #[gpui::test]
    fn a_screen_takes_the_keyboard_back_when_its_field_closes(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-overlay-field-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        let slot: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::default();
        let found = slot.clone();
        with_workspace(cx, vec![space], 0, move |_, _, cx| {
            *found.borrow_mut() = Some(cx.entity())
        });
        let workspace = slot.borrow_mut().take().unwrap();
        cx.update(|cx| {
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            cx.bind_keys([KeyBinding::new(
                "escape",
                CloseOverlay,
                Some("GentleWorkspace"),
            )]);
        });
        let shown = Rc::new(Cell::new(true));
        let (window, screen) = cx
            .update(|cx| {
                gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                    let workspace = workspace.clone();
                    let shown = shown.clone();
                    cx.new(move |cx| FieldProbe {
                        workspace,
                        field: cx.focus_handle(),
                        shown,
                    })
                })
            })
            .unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        let field = cx.update(|_, cx| screen.read(cx).field.clone());
        // The workspace's own listener, as the app registers it in
        // `Workspace::new`.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let watching = Workspace::watch_lost_focus(window, cx);
                ws._lifecycle.push(watching);
            })
        });
        draw(&mut cx);

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_profiles(window, cx)));
        draw(&mut cx);
        cx.update(|window, cx| {
            let ws = workspace.read(cx);
            assert!(ws.overlay.is_some(), "Profiles is open");
            assert!(ws.focus.is_focused(window), "Profiles took the keyboard");
        });

        // Its field takes the keyboard, then the field closes: nothing
        // focusable renders in its place.
        cx.update(|window, cx| field.focus(window, cx));
        draw(&mut cx);
        cx.update(|window, _| assert!(field.is_focused(window)));
        shown.set(false);
        // The frame that drops the field hands the keyboard back, and the one
        // after it draws the screen focused, so Esc has somewhere to go.
        draw(&mut cx);
        draw(&mut cx);
        cx.update(|window, cx| {
            assert!(
                workspace.read(cx).focus.is_focused(window),
                "the screen took the keyboard back"
            );
        });

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                workspace.read(cx).overlay.is_none(),
                "Esc closed the screen"
            );
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A new session (⌘N, the palette's "New session") opens a new agent tab
    /// in the same workspace and folder, shown and focused; the tab that was
    /// shown keeps its agent on the same conversation.
    #[gpui::test]
    fn a_new_session_opens_in_a_new_agent_tab(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-new-session-tab-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // A folder that's gone, so neither agent starts a backend.
        let saved = SavedPane {
            kind: PaneKind::Agent,
            cwd: root.join("gone"),
            path: None,
            session: None,
            title: None,
            served: None,
        };
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let first = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            ws.push_pane_tab(first, window, cx);
            let shown = ws.active_session().unwrap();
            let conversation = shown.read(cx).conversation();

            ws.run_palette_action(PaletteAction::NewTab, window, cx);

            assert_eq!(ws.current, 0, "same workspace");
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            assert_eq!(ws.space().unwrap().active, 1, "the new tab is shown");
            let new = ws.focused_pane().unwrap();
            assert_ne!(new, first);
            assert!(ws.panes[&new].item.focus.is_focused(window));
            assert_eq!(ws.panes[&new].item.kind, PaneKind::Agent);
            let opened = ws.panes[&new].session.clone().unwrap();
            assert_ne!(opened.entity_id(), shown.entity_id());
            assert_eq!(opened.read(cx).cwd(), &saved.cwd, "same folder");

            assert_eq!(ws.space().unwrap().tabs[0].leaves(), [first]);
            let kept = ws.panes[&first].session.clone().unwrap();
            assert_eq!(kept.entity_id(), shown.entity_id());
            assert_eq!(shown.read(cx).conversation(), conversation);
            assert_eq!(shown.read(cx).session_file(), None);
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    mod sign_in_on_a_machine {
        use std::time::{Duration, Instant};

        use gentle_core::commands::Screen;
        use gpui_kit::{Entity, TestAppContext, VisualTestContext};
        use pi_rpc::remote::relay::{self as wire, SessionInfo};
        use pi_rpc::remote::{Connection, Stream};
        use serde_json::{Value, json};

        use super::super::super::render::tests::drawn_workspace;
        use super::super::super::{Overlay, PaletteAction, Space, Workspace};
        use crate::features::providers::ProvidersView;
        use crate::features::remote::{
            self, OpenSession, SavedMachine, SessionRef, TestLoginConnections,
        };

        /// A folder for the test's files, removed after.
        struct Scratch(std::path::PathBuf);

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn relay_pair() -> (Connection, Connection) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let desktop = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (relay, _) = listener.accept().unwrap();
            (
                Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
                Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
            )
        }

        fn next_record(cx: &mut VisualTestContext, relay: &Connection) -> Value {
            let deadline = Instant::now() + Duration::from_secs(5);
            let incoming = relay.incoming();
            loop {
                cx.run_until_parked();
                if let Ok(record) = incoming.try_recv() {
                    return record;
                }
                assert!(Instant::now() < deadline, "no record reached the machine");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// A workspace with a local agent tab and a tab following session
        /// `s1` of "studio", whose server's `hello` is `hello`; the
        /// remote tab is shown.
        fn studio(
            cx: &mut TestAppContext,
            name: &str,
            hello: Value,
        ) -> (Entity<Workspace>, VisualTestContext, Scratch, String) {
            cx.executor().allow_parking();
            let dir = Scratch(
                std::env::temp_dir().join(format!("gentle-sign-in-{name}-{}", std::process::id())),
            );
            std::fs::create_dir_all(&dir.0).unwrap();
            let (workspace, mut cx) =
                drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
            let saved = SavedMachine {
                name: "studio".into(),
                host: "127.0.0.1".into(),
                port: 1,
                fingerprint: "SHA256:studio".into(),
            };
            let (follower, _follower_peer) = relay_pair();
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "s1".into(),
                title: "app".into(),
            };
            let fingerprint = saved.fingerprint.clone();
            cx.update(|window, cx| {
                remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
                let session = SessionInfo::named("s1", "app");
                remote::serve_machine(saved, follower, &hello, vec![session], cx);
                cx.set_global(TestLoginConnections::default());
                workspace.update(cx, |ws, cx| {
                    assert!(ws.active_machine(cx).is_none(), "no remote tab yet");
                    ws.on_open_remote_session(&OpenSession(at), window, cx)
                });
            });
            (workspace, cx, dir, fingerprint)
        }

        /// The Sign in screen shown, when it is.
        fn sign_in(
            workspace: &Entity<Workspace>,
            cx: &mut VisualTestContext,
        ) -> Entity<ProvidersView> {
            workspace.read_with(cx, |ws, _| match &ws.overlay {
                Some((Overlay::Providers(view), _)) => view.clone(),
                _ => panic!("the Sign in screen isn't shown"),
            })
        }

        /// A remote tab's Sign in, and its `/login`, sign in on its machine
        /// with that machine's own helper, never this computer's: the
        /// header says whose credentials these are, and every request goes
        /// there.
        #[gpui_kit::test]
        fn a_remote_tabs_sign_in_runs_on_its_machine(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "remote", hello.clone());
            for screen in [None, Some(Screen::Login)] {
                let (desktop, relay) = relay_pair();
                cx.update(|window, cx| {
                    cx.global_mut::<TestLoginConnections>()
                        .0
                        .push_back((desktop, hello.clone()));
                    workspace.update(cx, |ws, cx| match screen {
                        None => ws.open_providers(window, cx),
                        Some(screen) => {
                            ws.run_palette_action(PaletteAction::Screen(screen), window, cx)
                        }
                    });
                });
                // Only borrowed: the screen goes once it closes.
                sign_in(&workspace, &mut cx).read_with(&cx, |view, cx| {
                    assert_eq!(view.machine(), Some(fingerprint.as_str()));
                    let hint = view.hint(cx);
                    assert!(hint.contains("studio's Gentle Shell"), "{hint}");
                });
                assert_eq!(next_record(&mut cx, &relay), wire::login_open("login"));
                relay.send(&wire::login_opened("login")).unwrap();
                assert_eq!(
                    next_record(&mut cx, &relay),
                    wire::login_input("login", &pi_rpc::LoginRequest::List)
                );
                // Closing the screen stops the helper there.
                cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
                assert_eq!(next_record(&mut cx, &relay), wire::login_close("login"));
            }
        }

        /// A machine whose server is from before signing in there says so,
        /// by its name, and offers a terminal there; nothing is asked of
        /// this computer's helper or the machine.
        #[gpui_kit::test]
        fn an_older_server_says_why_and_never_signs_in_here(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "older", hello);
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_providers(window, cx)));
            let view = sign_in(&workspace, &mut cx);
            view.read_with(&cx, |view, _| {
                assert_eq!(view.machine(), Some(fingerprint.as_str()));
                let why = view.machine_refusal().expect("why it can't sign in there");
                assert!(
                    why.starts_with("studio's Gentle Shell server is older"),
                    "{why}"
                );
                assert!(why.contains("Open a terminal on studio"), "{why}");
            });
            cx.run_until_parked();
            assert!(
                cx.update(|_, cx| cx.global::<TestLoginConnections>().0.is_empty()),
                "no connection was taken"
            );
            assert!(cx.debug_bounds("providers-machine-terminal").is_some());
        }

        /// Profiles' Sign in (an apply kept the session's model for want of
        /// a sign-in there) opens the Sign in screen of the tab's machine.
        #[gpui_kit::test]
        fn profiles_sign_in_opens_the_tabs_machine(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "profiles", hello);
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_profiles(window, cx)));
            let profiles = workspace.read_with(&cx, |ws, _| match &ws.overlay {
                Some((Overlay::Profiles(view), _)) => view.clone(),
                _ => panic!("Profiles isn't shown"),
            });
            profiles.update(&mut cx, |view, cx| view.press_sign_in(cx));
            cx.run_until_parked();
            sign_in(&workspace, &mut cx).read_with(&cx, |view, _| {
                assert_eq!(view.machine(), Some(fingerprint.as_str()));
            });
        }

        /// A local tab's Sign in stays this computer's.
        #[gpui_kit::test]
        fn a_local_tab_signs_in_here(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, dir, _) = studio(cx, "local", hello);
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    assert!(ws.active_machine(cx).is_some(), "the remote tab");
                    let saved = super::super::SavedPane {
                        kind: super::super::PaneKind::Agent,
                        cwd: dir.0.join("gone"),
                        path: None,
                        session: None,
                        title: None,
                        served: None,
                    };
                    let pane = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
                    ws.push_pane_tab(pane, window, cx);
                    assert!(ws.active_machine(cx).is_none(), "a local agent");
                })
            });
        }
    }
}
