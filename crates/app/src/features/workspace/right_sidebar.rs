//! Workspace tools share the existing sidebar slot and its resize/slide state.

use super::*;
use crate::shared::language;

pub(super) const ACTIVITY_BAR_WIDTH: f32 = 42.;

#[derive(Clone, Copy)]
struct ShortcutDrag(LayoutTool);

impl Workspace {
    pub(super) fn active_right_tool(&self, cx: &App) -> LayoutTool {
        if self.sidebar_history_active {
            LayoutTool::History
        } else if self.sidebar_memory_active {
            LayoutTool::Engram
        } else if self.sidebar_agents_active {
            LayoutTool::Agents
        } else if self
            .sidebar
            .as_ref()
            .is_some_and(|tree| tree.read(cx).is_git_tab())
        {
            LayoutTool::Git
        } else {
            self.sidebar
                .as_ref()
                .map_or(self.layout_profiles.current().dock, |_| LayoutTool::Files)
        }
    }

    pub(super) fn right_sidebar_view(&self) -> Option<AnyView> {
        if self.sidebar_history_active {
            self.sidebar_history
                .as_ref()
                .map(|(_, view, _)| view.clone().into())
        } else if self.sidebar_memory_active {
            self.sidebar_memory
                .as_ref()
                .map(|(view, _)| view.clone().into())
        } else if self.sidebar_agents_active {
            self.sidebar_agents
                .as_ref()
                .map(|(view, _)| view.clone().into())
        } else {
            self.sidebar.clone().map(Into::into)
        }
    }

    pub(super) fn ensure_sidebar_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_memory.is_some() {
            return;
        }
        // The folder the focused tab works in, as the Memory screen opens on.
        let folder = crate::features::git::Folder::here(self.active_cwd(cx));
        let view = cx.new(|cx| MemoryView::new_docked(folder, window, cx));
        let subscription =
            cx.subscribe_in(&view, window, |this, _, _: &MemoryEvent, window, cx| {
                if this.sidebar_memory_active && this.sidebar_visible {
                    this.toggle_sidebar(window, cx);
                }
            });
        // A machine chosen in its picker holds while this tab is shown.
        cx.subscribe_in(
            &view,
            window,
            |this, memory, picked: &crate::features::memory::PickMachine, window, cx| {
                let pick = crate::features::memory::MachinePick {
                    machine: picked.0.clone(),
                    tab: this.tab().map(|tab| tab.id),
                };
                memory.update(cx, |memory, _| memory.set_pick(Some(pick)));
                this.sync_docked(window, cx);
                cx.notify();
            },
        )
        .detach();
        self.sidebar_memory = Some((view, subscription));
    }

    pub(super) fn ensure_sidebar_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_agents.is_some() {
            return;
        }
        let view = cx.new(|_| crate::features::agents_dock::AgentsDock::default());
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, _: &crate::features::agents_dock::Close, window, cx| {
                if this.sidebar_agents_active && this.sidebar_visible {
                    this.toggle_sidebar(window, cx);
                }
            },
        );
        self.sidebar_agents = Some((view, subscription));
    }

    /// Point the docked Agents panel at the shown tab's agent while it is on
    /// screen, and at none otherwise (its session then stops ticking and
    /// reading a helper's thread).
    pub(super) fn sync_agents_dock(&mut self, shown: bool, cx: &mut Context<Self>) {
        let Some((dock, _)) = self.sidebar_agents.as_ref() else {
            return;
        };
        let dock = dock.clone();
        let session = shown.then(|| self.tab_session(cx, |_| true)).flatten();
        dock.update(cx, |dock, cx| dock.follow(session, cx));
    }

    /// A helper picked in an agent's Helpers card (`pane` is that agent's
    /// pane): its activity shows in the docked Agents panel when that is on
    /// screen, which then follows that agent, else in the Agents window.
    pub(super) fn open_agent_activity(
        &mut self,
        pane: PaneId,
        session: &Entity<SessionView>,
        helper: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_visible
            && self.sidebar_agents_active
            && !self.files_sidebar_motion.suspended
            && let Some((dock, _)) = self.sidebar_agents.as_ref()
        {
            let dock = dock.clone();
            self.focus_pane(pane, window, cx);
            dock.update(cx, |dock, cx| dock.follow(Some(session.clone()), cx));
        }
        session.update(cx, |session, cx| session.show_agent_activity(helper, cx));
        cx.notify();
    }

    /// The workspace rooted at a folder on this computer, when one is:
    /// a docked history's scope belongs to that workspace (#1246).
    pub(super) fn space_at_root(&self, folder: &crate::features::git::Folder) -> Option<usize> {
        folder.machine().is_none().then(|| {
            self.spaces.iter().position(|space| {
                workspaces::root_key(space.root.clone())
                    == workspaces::root_key(folder.path().to_path_buf())
            })
        })?
    }

    /// The Space a new docked history at `folder` belongs to (#1246): the
    /// shown one when its root is `folder` (so a second Space at the same
    /// root keeps its own scope), else the workspace rooted at `folder`
    /// (a history opened from a tab working in another workspace's
    /// repository), else the shown one when its root lies inside `folder`
    /// (a workspace rooted in a subfolder of the repository opened at
    /// its top level, #1248). A folder on another machine, or one no
    /// workspace is rooted at or inside, has no owner (#1430 T4): no
    /// workspace preference seeds it (it opens at HEAD, or at the
    /// per-repository remembered choice) and its scope is never captured
    /// into one — a remote repository's HEAD fallback for a branch it
    /// lacks must not overwrite the shown workspace's local scope.
    fn history_owner(&self, folder: &crate::features::git::Folder) -> Option<usize> {
        if folder.machine().is_some() {
            return None;
        }
        let shown_at_folder = self.space().is_some_and(|space| {
            workspaces::root_key(space.root.clone())
                == workspaces::root_key(folder.path().to_path_buf())
        });
        if shown_at_folder {
            return Some(self.current);
        }
        if let Some(index) = self.space_at_root(folder) {
            return Some(index);
        }
        let folder_key = workspaces::root_key(folder.path().to_path_buf());
        self.space()
            .is_some_and(|space| workspaces::root_key(space.root.clone()).starts_with(&folder_key))
            .then_some(self.current)
    }

    /// Remember the docked history's shown scope for the Space that owns
    /// that view (#1246): switching away from it, saving the workspaces,
    /// replacing the view, or changing the shown workspace's root. The
    /// owner is the Space recorded when the view was created, so capture
    /// still resolves after the shown workspace has moved on, and a view
    /// showing another workspace's repository writes to that workspace,
    /// never to the shown one. A never-owned view is re-resolved only
    /// when a workspace owns the folder it shows (below); a workspace
    /// rooted elsewhere never captures it (#1430 T4).
    ///
    /// The binding is revalidated against the owner's current root: the
    /// workspace set-root command can move an inactive workspace in
    /// place without remounting this view, which then still shows the
    /// old repository. Writing its later selections into the moved
    /// workspace by Space ID would plant the old repository's scope
    /// (All, or a same-named branch) as the moved workspace's preference,
    /// so a root that no longer matches the folder the view shows
    /// suspends capture instead: the preference captured before (or
    /// at) the move stands, and this view writes nowhere while the
    /// owner is away from the folder. Suspension keeps the recorded
    /// owner identity — it is not cleared — so a later capture cannot
    /// re-resolve the view to another workspace still rooted at that
    /// folder and plant this view's filter there. If the owner later
    /// returns to that folder, the same identity resumes capture:
    /// selections made after the return are remembered again, in the
    /// same surviving view.
    pub(super) fn capture_history_scope(&mut self, cx: &App) {
        let Some((folder, view, owner)) = self.sidebar_history.clone() else {
            return;
        };
        let id = match owner {
            Some(id) => id,
            None => {
                // Never owned: bind only when a workspace owns the
                // folder this view shows. `history_owner` gives None
                // for a remote folder and for a folder no workspace is
                // rooted at, so those stay unwritten. A suspended
                // owned view never reaches here: it keeps its owner
                // id above, so it cannot be rebound to a sibling.
                let Some(index) = self.history_owner(&folder) else {
                    return;
                };
                let id = self.spaces[index].id;
                if let Some((_, _, bound)) = &mut self.sidebar_history {
                    *bound = Some(id);
                }
                id
            }
        };
        let Some(index) = self.spaces.iter().position(|space| space.id == id) else {
            return;
        };
        let owner_root = workspaces::root_key(self.spaces[index].root.clone());
        let folder_key = workspaces::root_key(folder.path().to_path_buf());
        // Still its owner's folder, or a folder above the owner's root
        // (the owner is rooted in a subfolder of the opened repository):
        // either way the shown scope is this workspace's.
        if owner_root != folder_key && !owner_root.starts_with(&folder_key) {
            // Suspended, not retired: keep the recorded owner id so
            // the next capture still resolves to this (away)
            // workspace and writes nowhere, instead of re-resolving
            // through the folder to whichever workspace is rooted
            // there now. When the owner returns to `folder` the
            // root matches again and capture resumes for it.
            return;
        }
        self.spaces[index].history_scope = view.read(cx).scope().clone();
    }

    /// The scope a new docked history opens with: its owning workspace's
    /// remembered scope (#1246), else HEAD's. The caller passes the owner
    /// it already resolved (canonicalizing root keys), so seeding and the
    /// recorded owner id always come from one lookup.
    fn history_scope_for(&self, owner: Option<usize>) -> crate::features::git::Scope {
        owner
            .and_then(|index| self.spaces.get(index))
            .map_or(crate::features::git::Scope::Head, |space| {
                space.history_scope.clone()
            })
    }

    /// Take the docked history down, remembering its scope and graph mode
    /// in the per-repository choices (#1248). Callers capture the owning
    /// workspace's persisted scope first (#1430); this only takes the
    /// view down and keeps both records.
    pub(super) fn drop_sidebar_history(&mut self, cx: &App) {
        if let Some((_, history, _)) = self.sidebar_history.take() {
            history.read(cx).remember(&mut self.history_choices);
        }
    }

    pub(super) fn ensure_sidebar_history(
        &mut self,
        cwd: crate::features::git::Folder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let integrated = self.layout_profiles.active == LayoutPreset::Expanded;
        if let Some((path, view, _)) = &self.sidebar_history
            && *path == cwd
        {
            view.update(cx, |view, cx| view.set_integrated_git(integrated, cx));
            return;
        }
        self.capture_history_scope(cx);
        self.drop_sidebar_history(cx);
        let owner_index = self.history_owner(&cwd);
        let owner = owner_index.map(|index| self.spaces[index].id);
        // The owning workspace's persisted scope, when one owns this
        // folder (#1430); `None` leaves the scope to the per-repository
        // remembered choices (#1248).
        let workspace_scope = owner_index.map(|index| self.history_scope_for(Some(index)));
        let remembered = self.history_choices.clone();
        let view = cx.new(|cx| {
            let mut view = crate::features::history::HistoryView::new_docked_remembered(
                cwd.clone(),
                workspace_scope.clone(),
                remembered,
                window,
                cx,
            );
            view.set_integrated_git(integrated, cx);
            view
        });
        cx.subscribe_in(
            &view,
            window,
            |this, _, event: &crate::features::history::OpenFullHistory, window, cx| {
                let Some(id) =
                    this.new_factory_pane(PaneKind::History, event.0.clone(), window, cx)
                else {
                    return;
                };
                if let Some(view) = this.panes.get(&id).and_then(|pane| {
                    pane.item
                        .view
                        .clone()
                        .downcast::<crate::features::history::HistoryView>()
                        .ok()
                }) {
                    view.update(cx, |view, cx| view.show(event.1.clone(), cx));
                }
                this.push_pane_tab(id, window, cx);
                if this.sidebar_visible && this.sidebar_history_active {
                    this.toggle_sidebar(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &view,
            window,
            |this, _, section: &crate::features::history::GitSection, window, cx| {
                if this.layout_profiles.active == LayoutPreset::Expanded {
                    this.return_to_git_section(*section, window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &view,
            window,
            |this, _, _: &crate::features::history::ChooseGitFolder, window, cx| {
                this.choose_root(window, cx);
            },
        )
        .detach();
        self.sidebar_history = Some((cwd, view, owner));
    }

    /// Changes or Branches ran a Git action in the work tree at `toplevel`
    /// (here or on another machine): the docked history reads it again when
    /// it shows that repository, shown or not.
    pub fn reload_docked_history(
        &mut self,
        toplevel: &crate::features::git::Folder,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, history, _)) = &self.sidebar_history {
            history.update(cx, |history, cx| history.reload_if_shows(toplevel, cx));
        }
    }

    /// The Git history of the repository at `folder` (another machine's
    /// for a tab following one of its sessions), docked.
    pub fn show_git_history(
        &mut self,
        folder: crate::features::git::Folder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_sidebar_history(folder, window, cx);
    }

    /// Point the docked Git history and Memory at the focused tab: the
    /// history reads another machine's repository while that tab follows
    /// one of its sessions and its server runs git (the root here again
    /// once a tab here is focused), and says why not when that server
    /// can't; Memory reads that machine's Engram for the session's folder
    /// there when its server reads it, also while a diff or file of that
    /// machine is focused, and otherwise says why it shows nothing. A tab of
    /// this computer brings the folder it works in (its agent's, or a
    /// shell's after `cd`), as the Memory screen opens on it (#767). A
    /// machine picked in Memory's picker overrides that while the tab it was
    /// picked in is shown (and that machine still reads its Engram).
    pub(super) fn sync_docked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_focused_shell(cx);
        let remote = self.focused_remote_git(cx);
        let tab = self.tab().map(|tab| tab.id);
        let picked = self.sidebar_memory.as_ref().and_then(|(memory, _)| {
            let pick = memory.read(cx).pick()?;
            let folder = (pick.tab == tab)
                .then(|| self.picked_memory_folder(pick.machine.as_deref(), cx))
                .flatten();
            Some((memory.clone(), folder))
        });
        if let Some((memory, folder)) = picked {
            match folder {
                Some((folder, project)) => memory.update(cx, |memory, cx| {
                    memory.set_unavailable(None, cx);
                    if project {
                        memory.read_for(folder, cx);
                    } else {
                        memory.read_anywhere(folder, cx);
                    }
                }),
                None => memory.update(cx, |memory, _| memory.set_pick(None)),
            }
        }
        if let Some((memory, _)) = &self.sidebar_memory
            && memory.read(cx).pick().is_none()
        {
            let there = self.focused_remote_memory(cx);
            let reason = match (&there, &remote) {
                (Some(_), _) | (None, None) => None,
                (None, Some(Ok(folder))) => folder
                    .machine()
                    .map(|machine| crate::features::remote::git_only(machine.name(), false, cx)),
                (None, Some(Err(reason))) => Some(reason.clone()),
            };
            // A shell of another machine whose folder isn't listed yet
            // keeps what Memory shows: this computer's isn't that machine's.
            let remote_shell = self
                .focused_pane()
                .and_then(|id| self.panes.get(&id))
                .and_then(|pane| pane.terminal_view())
                .is_some_and(|view| view.read(cx).is_remote());
            let folder = there.or_else(|| {
                (remote.is_none() && !remote_shell)
                    .then(|| crate::features::git::Folder::here(self.active_cwd(cx)))
            });
            memory.update(cx, |memory, cx| {
                memory.set_unavailable(reason, cx);
                if let Some(folder) = folder {
                    memory.read_for(folder, cx);
                }
            });
        }
        let Some((shown, history, _)) = self.sidebar_history.clone() else {
            return;
        };
        let reason = match &remote {
            Some(Err(reason)) => Some(reason.clone()),
            _ => None,
        };
        history.update(cx, |history, cx| history.set_unavailable(reason, cx));
        if !self.sidebar_history_active {
            return;
        }
        let wanted = match remote {
            Some(Ok(folder)) => Some(folder),
            _ if shown.is_remote() => Some(crate::features::git::Folder::here(self.root())),
            _ => None,
        };
        if let Some(folder) = wanted.filter(|folder| *folder != shown) {
            self.ensure_sidebar_history(folder, window, cx);
        }
    }

    pub(super) fn show_sidebar_history(
        &mut self,
        cwd: crate::features::git::Folder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_sidebar_history(cwd, window, cx);
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        self.sidebar_history_active = true;
        self.sidebar_memory_active = false;
        self.sidebar_agents_active = false;
        self.layout_profiles.current_mut().dock = LayoutTool::History;
        self.schedule_save(cx);
        if self.sidebar_visible {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(false));
            cx.notify();
        } else {
            self.toggle_sidebar(window, cx);
        }
    }

    fn return_to_git_section(
        &mut self,
        section: crate::features::history::GitSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_history_active = false;
        self.sidebar_memory_active = false;
        self.sidebar_agents_active = false;
        self.layout_profiles.current_mut().dock = LayoutTool::Git;
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        if let Some(tree) = self.sidebar.clone() {
            tree.update(cx, |tree, cx| tree.show_git_section(section, window, cx));
        }
        if self.sidebar_visible {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(true));
        } else {
            self.toggle_sidebar(window, cx);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Show `tool` in the right dock without ever hiding it: unlike
    /// `select_right_tool`, a tool already shown stays shown. In Expanded,
    /// History is a section of Git, so Git counts as shown there.
    pub(super) fn reveal_right_tool(
        &mut self,
        tool: LayoutTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.right_tool_shown()
            && match self.active_right_tool(cx) {
                LayoutTool::History => {
                    tool == LayoutTool::Git && self.layout_profiles.active == LayoutPreset::Expanded
                }
                active => active == tool,
            };
        if !shown {
            self.select_right_tool(tool, window, cx);
        }
    }

    pub(super) fn select_right_tool(
        &mut self,
        tool: LayoutTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // History is a section of Git in Expanded, including when the dock
        // is closed and reopened with the Git shortcut.
        if tool == LayoutTool::Git
            && self.layout_profiles.active == LayoutPreset::Expanded
            && self.sidebar_history_active
        {
            self.request_sidebar(window, cx);
            return;
        }
        if self.sidebar_visible && self.active_right_tool(cx) == tool {
            self.request_sidebar(window, cx);
            return;
        }
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        if tool == LayoutTool::History {
            let cwd = self.history_folder(cx);
            self.show_sidebar_history(cwd, window, cx);
            return;
        }
        self.sidebar_history_active = false;
        self.sidebar_memory_active = tool == LayoutTool::Engram;
        self.sidebar_agents_active = tool == LayoutTool::Agents;
        self.layout_profiles.current_mut().dock = tool;
        self.schedule_save(cx);
        if self.sidebar_memory_active {
            self.ensure_sidebar_memory(window, cx);
        } else if self.sidebar_agents_active {
            self.ensure_sidebar_agents(window, cx);
        } else if let Some(tree) = self.sidebar.clone() {
            tree.update(cx, |tree, cx| {
                tree.select_sidebar_tool(tool == LayoutTool::Git, window, cx);
            });
        }
        if self.sidebar_visible {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(
                self.files_sidebar_visible(),
            ));
            cx.notify();
        } else {
            self.toggle_sidebar(window, cx);
        }
    }

    /// Tower has its own tab, unlike the docked tools and overlay screens.
    fn shown_tower(&self) -> Option<PaneId> {
        self.tab()?.leaves().into_iter().find(|id| {
            self.panes
                .get(id)
                .is_some_and(|pane| pane.item.kind == PaneKind::Tower)
        })
    }

    /// Keep the owning session, but only display panels from the visible tab.
    pub(super) fn agents_overlay_session(&self, cx: &App) -> Option<Entity<SessionView>> {
        self.tab_session(cx, |session| session.read(cx).agents_panel_open())
    }

    /// The shown tab's agent that `keep` accepts: the focused pane's, else
    /// the first pane's (a canvas pane's is the agent floating over it).
    pub(super) fn tab_session(
        &self,
        cx: &App,
        keep: impl Fn(&Entity<SessionView>) -> bool,
    ) -> Option<Entity<SessionView>> {
        let tab = self.tab()?;
        let session = |id: PaneId| {
            self.panes
                .get(&id)
                .and_then(|pane| pane.session.clone())
                .or_else(|| self.canvas_view(id)?.read(cx).visible_agent_session())
                .filter(&keep)
        };
        tab.focused()
            .and_then(session)
            .or_else(|| tab.leaves().into_iter().find_map(session))
    }

    fn agents_window_open(&self, cx: &App) -> bool {
        self.agents_overlay_session(cx).is_some()
    }

    fn toggle_rail_command(
        &mut self,
        action: PaletteAction,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        }
        match action {
            PaletteAction::Devices => self.toggle_devices(cx),
            PaletteAction::Screen(Screen::Tower) if self.shown_tower().is_some() => {
                if let Some(id) = self.shown_tower() {
                    self.close_pane(id, window, cx);
                }
            }
            _ if !selected => self.run_palette_action(action, window, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Whether the right tool is on, and there was room for it.
    pub(super) fn right_tool_shown(&self) -> bool {
        self.right_tool_on() && !self.files_sidebar_motion.suspended
    }

    fn rail_has_open_panel(&self, cx: &App) -> bool {
        self.right_tool_shown()
            || self.overlay.is_some()
            || (self.devices.read(cx).visible() && !self.home_hides_devices(cx))
            || self.agents_window_open(cx)
    }

    pub(super) fn toggle_rail_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rail_has_open_panel(cx) {
            self.request_sidebar(window, cx);
            return;
        }
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        }
        if self.right_tool_shown() {
            self.toggle_sidebar(window, cx);
        }
        if self.devices.read(cx).visible() && !self.home_hides_devices(cx) {
            // The tool whose place they took would come back as they go.
            let displaced = !self.devices.read(cx).responsive_floating()
                && self.files_sidebar_motion.suspended
                && self.right_tool_on();
            if displaced {
                self.switch_sidebar(window, cx);
            }
            self.devices.update(cx, |panel, cx| panel.hide(cx));
        }
        if let Some(session) = self.agents_overlay_session(cx) {
            session.update(cx, |session, cx| session.close_agents_panel(cx));
        }
        cx.notify();
    }

    /// Capture live resize/visibility changes in just the active preset.
    pub(crate) fn presentation_snapshot(&self, cx: &App) -> LayoutProfiles {
        let mut profiles = self.layout_profiles.clone();
        let p = profiles.current_mut();
        p.tab_layout = self.tab_layout;
        p.tabs_sidebar_hidden = self.tabs_sidebar_hidden;
        p.sidebar_visible = self.sidebar_visible;
        p.dock = self.active_right_tool(cx);
        p.tabs_width = self.tabs_sidebar_width;
        p.files_width = self.files_sidebar_width;
        profiles
    }

    pub(super) fn apply_presentation(
        &mut self,
        mut profiles: LayoutProfiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        profiles.normalize();
        let p = profiles.current().clone();
        let switched = profiles.active != self.layout_profiles.active;
        let old_nav = self.navigation_visible();
        let old_dock = self.active_right_tool(cx);
        self.cancel_workspace_rename_state(cx);
        self.layout_profiles = profiles;
        let integrated = self.layout_profiles.active == LayoutPreset::Expanded;
        if let Some(tree) = self.sidebar.clone() {
            tree.update(cx, |tree, cx| {
                tree.set_original_tabs(p.original_controls, cx);
                tree.set_integrated_history(integrated, cx);
            });
        }
        if let Some((_, view, _)) = &self.sidebar_history {
            view.update(cx, |view, cx| view.set_integrated_git(integrated, cx));
        }
        self.tab_layout = p.tab_layout;
        self.sidebar_compact = p.navigation_compact();
        self.tabs_sidebar_hidden = p.tabs_sidebar_hidden;
        self.tabs_sidebar_width = p.tabs_width;
        self.files_sidebar_width = p.files_width;
        if old_nav != self.navigation_visible() {
            // Switching placement is atomic: the other tab list is already
            // gone, so never animate the new one from zero width.
            self.tabs_sidebar_motion.retarget(old_nav, true);
        }
        if old_dock != p.dock {
            self.sidebar_memory_active = p.dock == LayoutTool::Engram;
            self.sidebar_history_active = p.dock == LayoutTool::History;
            self.sidebar_agents_active = p.dock == LayoutTool::Agents;
            if self.sidebar_memory_active {
                self.ensure_sidebar_memory(window, cx);
            } else if self.sidebar_agents_active {
                self.ensure_sidebar_agents(window, cx);
            } else if self.sidebar_history_active {
                self.ensure_sidebar_history(self.history_folder(cx), window, cx);
            } else if let Some(tree) = self.sidebar.clone() {
                tree.update(cx, |tree, cx| {
                    tree.select_sidebar_tool(p.dock == LayoutTool::Git, window, cx);
                });
            }
        }
        if switched && !p.sidebar_visible {
            // A focus layout hides auxiliary surfaces without closing any
            // agent session, device, or central work tab.
            if self.devices.read(cx).visible() {
                self.devices.update(cx, |panel, cx| panel.hide(cx));
            }
            if let Some(session) = self.agents_overlay_session(cx) {
                session.update(cx, |session, cx| session.close_agents_panel(cx));
            }
        }
        if self.sidebar_visible != p.sidebar_visible {
            self.switch_sidebar(window, cx);
        } else {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(
                self.files_sidebar_visible(),
            ));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn shortcut_selected(&self, tool: LayoutTool, cx: &App) -> bool {
        if tool.docked() {
            let active = self.active_right_tool(cx);
            let integrated_history = self.layout_profiles.active == LayoutPreset::Expanded
                && tool == LayoutTool::Git
                && active == LayoutTool::History;
            return self.sidebar_visible
                && !self.files_sidebar_motion.suspended
                && (active == tool || integrated_history);
        }
        match tool {
            LayoutTool::Devices => {
                let devices = self.devices.read(cx);
                devices.visible() && !devices.responsive_suspended() && !self.home_hides_devices(cx)
            }
            LayoutTool::Tower => self.shown_tower().is_some(),
            LayoutTool::Docs => matches!(self.overlay, Some((Overlay::Docs(_), _))),
            LayoutTool::Usage => matches!(self.overlay, Some((Overlay::Usage(_), _))),
            LayoutTool::Profiles => matches!(self.overlay, Some((Overlay::Profiles(_), _))),
            LayoutTool::Sessions => matches!(self.overlay, Some((Overlay::Sessions(_), _))),
            LayoutTool::Providers => matches!(self.overlay, Some((Overlay::Providers(_), _))),
            LayoutTool::Configuration => matches!(self.overlay, Some((Overlay::Settings(_), _))),
            _ => false,
        }
    }

    fn activate_shortcut(&mut self, tool: LayoutTool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.agents_overlay_session(cx) {
            session.update(cx, |session, cx| session.close_agents_panel(cx));
        }
        if tool.docked() {
            if self.overlay.is_some() {
                self.close_overlay(window, cx);
            }
            self.select_right_tool(tool, window, cx);
            return;
        }
        let selected = self.shortcut_selected(tool, cx);
        let action = match tool {
            LayoutTool::Docs => PaletteAction::Docs,
            LayoutTool::Devices => PaletteAction::Devices,
            LayoutTool::Usage => PaletteAction::Usage,
            LayoutTool::Tower => PaletteAction::Screen(Screen::Tower),
            LayoutTool::Profiles => PaletteAction::Profiles,
            LayoutTool::Sessions => PaletteAction::Sessions,
            LayoutTool::Providers => PaletteAction::Providers,
            LayoutTool::Configuration => PaletteAction::Settings,
            _ => return,
        };
        self.toggle_rail_command(action, selected, window, cx);
    }

    fn move_shortcut(
        &mut self,
        tool: LayoutTool,
        placement: ToolPlacement,
        before: Option<LayoutTool>,
        cx: &mut Context<Self>,
    ) {
        let p = self.layout_profiles.current_mut();
        p.place(tool, placement);
        if let Some(target) = before {
            p.move_before(tool, target);
        }
        // A context-menu edit while Configuration is open must not be
        // overwritten by the settings view's next edit.
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            let view = view.clone();
            let profiles = self.presentation_snapshot(cx);
            view.update(cx, |view, cx| view.sync_presentation(profiles, cx));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn shortcut_menu(
        &mut self,
        tool: LayoutTool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let current = self
            .layout_profiles
            .current()
            .shortcuts
            .iter()
            .find(|s| s.tool == tool)
            .map(|s| s.placement);
        let names = ToolPlacement::ALL.map(|placement| language::text(cx, placement.label_key()));
        self.open_owned_menu(
            "layout-tool-menu",
            position,
            move |mut menu, _, _| {
                for (placement, name) in ToolPlacement::ALL.into_iter().zip(&names) {
                    let weak = weak.clone();
                    let label = if current == Some(placement) {
                        format!("✓ {name}")
                    } else {
                        name.clone()
                    };
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.close_menu(window, cx);
                            this.move_shortcut(tool, placement, None, cx);
                        });
                    }));
                }
                menu
            },
            window,
            cx,
        );
    }

    fn shortcut_button(
        &self,
        tool: LayoutTool,
        placement: ToolPlacement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.shortcut_selected(tool, cx);
        let size = if placement == ToolPlacement::Title {
            28.
        } else {
            34.
        };
        h_flex()
            .id(("layout-shortcut", tool as usize))
            .role(Role::Button)
            .aria_label(language::text(cx, tool.label_key()))
            .aria_toggled(selected.into())
            .size(rems(size / 16.))
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(ui::raised()).text_color(ui::fg()))
            .when(!selected, |d| {
                d.text_color(ui::muted())
                    .hover(|d| d.bg(ui::surface_hover()))
            })
            .tooltip(move |window, cx| {
                Tooltip::new(language::text(cx, tool.label_key())).build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.shortcut_menu(tool, event.position, window, cx);
                }),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.activate_shortcut(tool, window, cx)),
            )
            .on_drag(ShortcutDrag(tool), |drag, _, _, cx| {
                let label = language::text(cx, drag.0.label_key());
                cx.new(|_| DragChip(label.into()))
            })
            .drag_over::<ShortcutDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ShortcutDrag, _, cx| {
                cx.stop_propagation();
                this.move_shortcut(drag.0, placement, Some(tool), cx);
            }))
            .child(Icon::new(tool.icon()))
            .test_support()
            .into_any_element()
    }

    pub(super) fn render_title_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let placement = ToolPlacement::Title;
        h_flex()
            .id("layout-title-tools")
            .gap_1()
            .min_w(rems(20. / 16.))
            .drag_over::<ShortcutDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ShortcutDrag, _, cx| {
                this.move_shortcut(drag.0, placement, None, cx);
            }))
            .children(
                self.layout_profiles
                    .current()
                    .shortcuts
                    .iter()
                    .filter(|s| s.placement == placement)
                    .map(|s| self.shortcut_button(s.tool, placement, cx)),
            )
    }

    pub(super) fn render_activity_bar(
        &self,
        placement: ToolPlacement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel_open = self.rail_has_open_panel(cx);
        let id = if placement == ToolPlacement::Left {
            "layout-left-rail"
        } else {
            "layout-right-rail"
        };
        let mut rail = v_flex()
            .id(id)
            .w(rems(ACTIVITY_BAR_WIDTH / 16.))
            .h_full()
            .flex_none()
            .items_center()
            .gap_1()
            .py_2()
            .rounded_xl()
            .bg(ui::panel())
            .border_1()
            .border_color(crate::shared::panel_borders::edge(cx))
            .drag_over::<ShortcutDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ShortcutDrag, _, cx| {
                this.move_shortcut(drag.0, placement, None, cx);
            }));
        if placement == ToolPlacement::Right {
            let toggle_label = language::text(
                cx,
                if panel_open {
                    "workspace.rail.hide_panels"
                } else {
                    "workspace.rail.show_panel"
                },
            );
            rail = rail.child(
                h_flex()
                    .id("right-sidebar-toggle")
                    .role(Role::Button)
                    .aria_label(toggle_label)
                    .size(rems(34. / 16.))
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(ui::muted())
                    .hover(|d| d.bg(ui::surface_hover()))
                    .tooltip(move |window, cx| {
                        Tooltip::new(language::text(
                            cx,
                            if panel_open {
                                "workspace.rail.hide_panels"
                            } else {
                                "workspace.rail.show_panel"
                            },
                        ))
                        .build(window, cx)
                    })
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_rail_panels(window, cx)),
                    )
                    .child(Icon::new(if panel_open {
                        IconName::PanelRightClose
                    } else {
                        IconName::PanelRightOpen
                    }))
                    .test_support(),
            );
        }
        let scroll_id = if placement == ToolPlacement::Left {
            "layout-left-scroll"
        } else {
            "layout-right-scroll"
        };
        let profile = self.layout_profiles.current();
        let footer = profile
            .rail_tools(placement, true)
            .map(|tool| self.shortcut_button(tool, placement, cx))
            .collect::<Vec<_>>();
        rail.child(
            // No scrollbar: the kit's thumb (6–8 px plus its inset) is wider
            // than the 4 px beside the 34 px buttons and would cover them.
            v_flex()
                .id(scroll_id)
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .gap_1()
                .overflow_y_scroll()
                .children(
                    profile
                        .rail_tools(placement, false)
                        .map(|tool| self.shortcut_button(tool, placement, cx)),
                ),
        )
        .when(!footer.is_empty(), |rail| {
            rail.child(
                v_flex()
                    .flex_none()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(ui::border())
                    .children(footer),
            )
        })
    }
}

#[cfg(test)]
mod history_refresh_tests {
    use std::path::Path;

    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::super::{
        Space, Workspace,
        render::tests::{drawn_workspace, drawn_workspaces},
    };
    use crate::features::git::{self, Folder, Scope};
    use crate::features::history::GitSection;
    use crate::features::workspaces::LayoutTool;

    /// A repository at `dir` on `main` with one commit, `first`, that
    /// commits without signing whatever the user's configuration says.
    fn repository(dir: &Path, first: &str) -> bool {
        if pi_rpc::command("git").arg("--version").output().is_err() {
            return false;
        }
        std::fs::create_dir_all(dir).unwrap();
        let here = Folder::here(dir);
        git::run(&here, &["init", "-q", "-b", "main"]).unwrap();
        for (key, value) in [
            ("user.name", "T"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git::run(&here, &["config", key, value]).unwrap();
        }
        commit(dir, "a.txt", first);
        true
    }

    /// `file` written and committed in `dir` with `subject`, outside the app.
    fn commit(dir: &Path, file: &str, subject: &str) {
        std::fs::write(dir.join(file), subject).unwrap();
        let here = Folder::here(dir);
        git::run(&here, &["add", file]).unwrap();
        git::run(&here, &["commit", "-q", "-m", subject]).unwrap();
    }

    /// A workspace at `root` with its sidebar mounted as the app mounts it,
    /// the docked history showing the repository at `shown`, then the Git
    /// tool (Changes, or Branches) on screen instead, both read.
    fn workspace(
        cx: &mut TestAppContext,
        root: &Path,
        shown: &Path,
        section: GitSection,
    ) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.to_path_buf()), 1280., 1.);
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
            workspace.update(cx, |ws, cx| {
                ws.show_git_history(Folder::here(shown), window, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_right_tool(LayoutTool::Git, window, cx);
                let tree = ws.sidebar.clone().unwrap();
                tree.update(cx, |tree, cx| tree.show_git_section(section, window, cx));
            })
        });
        cx.run_until_parked();
        (workspace, cx)
    }

    #[gpui_kit::test]
    fn changes_poll_updates_the_matching_review_count(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        let (workspace, mut cx) = workspace(cx, &root, &root, GitSection::Changes);
        let (changes, session) = cx.update(|window, cx| {
            window.activate_window();
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            workspace.update(cx, |ws, cx| {
                ws.open_agent_tab(root.clone(), window, cx);
                let session = ws.sessions().pop().unwrap();
                session.update(cx, |s, cx| s.refresh_git(cx));
                let tree = ws.sidebar.as_ref().unwrap();
                (tree.read(cx).git_views().0, session)
            })
        });
        cx.run_until_parked();
        session.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(0)));
        std::fs::write(root.join("external.txt"), "outside editor").unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
        changes.read_with(&cx, |changes, _| assert_eq!(changes.change_count(), 1));
        session.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(1)));
    }

    fn workspace_with_child(
        cx: &mut TestAppContext,
        root: &Path,
    ) -> (Entity<Workspace>, VisualTestContext) {
        let sub = root.join("package");
        std::fs::create_dir_all(&sub).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.into()), 1280., 1.);
        cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
            workspace.update(cx, |ws, cx| {
                ws.open_agent_tab(sub, window, cx);
                ws.sessions()[0].update(cx, |s, cx| s.refresh_git(cx));
            });
        });
        cx.run_until_parked();
        (workspace, cx)
    }

    #[gpui_kit::test]
    fn files_updates_review_counts_after_missing_child_identity(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        // Git reports the physical spelling, not necessarily the opened path.
        #[cfg(windows)]
        let root = {
            std::fs::create_dir(&root).unwrap();
            scratch.0.join("APP")
        };
        // The child's first root lookup fails before the repository exists.
        let (workspace, mut cx) = workspace_with_child(cx, &root);
        let (tree, child) = workspace.read_with(&cx, |ws, _| {
            (ws.sidebar.clone().unwrap(), ws.sessions().pop().unwrap())
        });
        child.read_with(&cx, |s, _| assert_eq!(s.review_count(), None));
        if !repository(&root, "first") {
            return;
        }
        std::fs::write(root.join("external.txt"), "new").unwrap();
        let poll = git::observe(&Folder::here(&root), None).unwrap();
        assert_eq!(poll.snapshot.as_ref().unwrap().files.len(), 1);
        assert!(poll.still_covers(&Folder::here(root.join("package"))));
        tree.update(&mut cx, |_, cx| cx.emit(poll));
        cx.run_until_parked();
        child.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(1)));
    }

    #[gpui_kit::test]
    fn files_updates_review_counts_when_parent_gains_an_index(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = Folder::here(&scratch.0);
        git::run(&root, &["init", "-q"]).unwrap();
        std::fs::write(scratch.0.join("external.txt"), "new").unwrap();
        let (workspace, mut cx) = workspace_with_child(cx, &scratch.0);
        let (tree, child) = workspace.read_with(&cx, |ws, _| {
            (ws.sidebar.clone().unwrap(), ws.sessions().pop().unwrap())
        });
        child.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(0)));

        git::run(&root, &["add", "external.txt"]).unwrap();
        let poll = git::observe(&root, None).unwrap();
        tree.update(&mut cx, |_, cx| cx.emit(poll));
        cx.run_until_parked();
        child.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(1)));
    }

    #[gpui_kit::test]
    fn files_updates_review_counts_rejects_dirty_child_after_equal_poll(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        let (workspace, mut cx) = workspace_with_child(cx, &root);
        let (tree, child) = workspace.read_with(&cx, |ws, _| {
            (ws.sidebar.clone().unwrap(), ws.sessions().pop().unwrap())
        });
        child.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(0)));
        let temporary = root.join("temporary.txt");
        std::fs::write(&temporary, "new").unwrap();
        let delayed = git::observe(&Folder::here(root.join("package")), None).unwrap();
        assert_eq!(delayed.snapshot.as_ref().unwrap().files.len(), 1);
        std::fs::remove_file(temporary).unwrap();
        let poll = git::observe(&Folder::here(&root), None).unwrap();
        tree.update(&mut cx, |_, cx| cx.emit(poll));
        cx.run_until_parked();
        child.update(&mut cx, |s, cx| s.observe_sidebar_git(&delayed, cx));
        child.read_with(&cx, |s, _| assert_eq!(s.review_count(), Some(0)));
    }

    #[gpui_kit::test]
    fn files_updates_review_counts_in_every_matching_tab(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        for n in 0..4 {
            std::fs::write(root.join(format!("{n}.txt")), "new").unwrap();
        }
        check_review_counts(cx, &root, 4, Subfolder::Shared);
    }

    #[gpui_kit::test]
    fn files_does_not_publish_parent_changes_to_a_new_nested_repo(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        std::fs::write(root.join("dirty.txt"), "new").unwrap();
        check_review_counts(cx, &root, 1, Subfolder::BecomesRepository);
    }

    #[gpui_kit::test]
    fn files_updates_review_counts_under_an_unindexed_parent(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("selected");
        std::fs::create_dir_all(&root).unwrap();
        git::run(&Folder::here(&scratch.0), &["init", "-q"]).unwrap();
        std::fs::write(scratch.0.join("outside.txt"), "outside").unwrap();
        std::fs::write(root.join("inside.txt"), "inside").unwrap();
        check_review_counts(cx, &root, 1, Subfolder::Scoped);
    }

    enum Subfolder {
        Shared,
        Scoped,
        BecomesRepository,
    }

    fn check_review_counts(
        cx: &mut TestAppContext,
        root: &Path,
        initial: usize,
        subfolder: Subfolder,
    ) {
        let sub = root.join("package");
        std::fs::create_dir(&sub).unwrap();
        if !matches!(subfolder, Subfolder::Scoped) {
            commit(root, "package/lib.txt", "package");
        }
        let second = root.join("second");
        if matches!(subfolder, Subfolder::Shared) {
            std::fs::create_dir(&second).unwrap();
        }
        let other = root.with_file_name("other");
        assert!(repository(&other, "independent"));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.into()), 1280., 1.);
        let (tree, sessions) = cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
            workspace.update(cx, |ws, cx| {
                for dir in [other.as_path(), &sub, &sub, root, root] {
                    ws.open_agent_tab(dir.into(), window, cx);
                }
                let shared = matches!(subfolder, Subfolder::Shared);
                if shared {
                    ws.open_agent_tab(second.clone(), window, cx);
                }
                let sessions = ws.sessions();
                assert_eq!(sessions.len(), 5 + usize::from(shared));
                for tab in &sessions {
                    tab.update(cx, |s, cx| s.refresh_git(cx));
                }
                (ws.sidebar.clone().unwrap(), sessions)
            })
        });
        let check = |cx: &mut VisualTestContext, count| {
            cx.run_until_parked();
            for tab in &sessions {
                tab.read_with(cx, |s, _| {
                    let expected = if s.cwd() == &other {
                        0
                    } else if s.cwd() == &sub {
                        match subfolder {
                            Subfolder::Shared => count,
                            Subfolder::Scoped => 0,
                            Subfolder::BecomesRepository => initial,
                        }
                    } else {
                        count
                    };
                    assert_eq!(s.review_count(), Some(expected), "{}", s.cwd().display());
                });
            }
        };
        check(&mut cx, initial);
        if matches!(subfolder, Subfolder::BecomesRepository) {
            // The tab's last successful inventory still belongs to the parent.
            git::run(&Folder::here(&sub), &["init", "-q"]).unwrap();
        }
        let added = root.join("external.txt");
        std::fs::write(&added, "outside editor").unwrap();
        if matches!(subfolder, Subfolder::Shared) {
            // A newer direct read leaves only package eligible for the first
            // poll. Both need its successor before verification can run.
            let first = git::observe(&Folder::here(root), None).unwrap();
            let direct = git::observe(&Folder::here(&second), None).unwrap();
            for tab in &sessions {
                tab.update(&mut cx, |s, cx| s.observe_sidebar_git(&direct, cx));
            }
            let extra = root.join("another.txt");
            std::fs::write(&extra, "second poll").unwrap();
            let latest = git::observe(&Folder::here(root), None).unwrap();
            tree.update(&mut cx, |_, cx| {
                cx.emit(first);
                cx.emit(latest);
            });
            check(&mut cx, initial + 2);
            std::fs::remove_file(extra).unwrap();
        }
        tree.update(&mut cx, |tree, cx| tree.refresh(cx));
        check(&mut cx, initial + 1);
        std::fs::remove_file(added).unwrap();
        tree.update(&mut cx, |tree, cx| tree.refresh(cx));
        check(&mut cx, initial);
    }

    /// The subjects the docked history lists, without pressing its refresh
    /// button.
    fn docked(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = workspace.read(cx);
            ws.sidebar_history.as_ref().unwrap().1.read(cx).subjects()
        })
    }

    /// Commit what is staged at `root` from the sidebar's Changes.
    fn commit_from_changes(
        workspace: &Entity<Workspace>,
        summary: &str,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|window, cx| {
            let tree = workspace.read(cx).sidebar.clone().unwrap();
            let (changes, _) = tree.read(cx).git_views();
            changes.update(cx, |changes, cx| changes.commit_as(summary, window, cx));
        });
        cx.run_until_parked();
    }

    /// A commit from Changes shows in the docked history of its repository
    /// at once, with no refresh pressed.
    #[gpui_kit::test]
    fn a_commit_from_changes_shows_in_the_docked_history(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        let (workspace, mut cx) = workspace(cx, &root, &root, GitSection::Changes);
        assert_eq!(docked(&workspace, &mut cx), ["first"]);

        std::fs::write(root.join("b.txt"), "b").unwrap();
        git::run(&Folder::here(&root), &["add", "b.txt"]).unwrap();
        commit_from_changes(&workspace, "second", &mut cx);
        let log = git::run(&Folder::here(&root), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log.trim(), "second");
        assert_eq!(docked(&workspace, &mut cx), ["second", "first"]);
    }

    /// A branch switched to from Branches shows in the docked history of its
    /// repository at once, with no refresh pressed.
    #[gpui_kit::test]
    fn a_switch_from_branches_shows_in_the_docked_history(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        let here = Folder::here(&root);
        git::run(&here, &["switch", "-q", "-c", "other"]).unwrap();
        commit(&root, "b.txt", "on other");
        git::run(&here, &["switch", "-q", "main"]).unwrap();
        let (workspace, mut cx) = workspace(cx, &root, &root, GitSection::Branches);
        assert_eq!(docked(&workspace, &mut cx), ["first"]);

        cx.update(|window, cx| {
            let tree = workspace.read(cx).sidebar.clone().unwrap();
            let (_, refs) = tree.read(cx).git_views();
            refs.update(cx, |refs, cx| refs.switch_to("other", window, cx));
        });
        cx.run_until_parked();
        let head = git::run(&here, &["branch", "--show-current"]).unwrap();
        assert_eq!(head.trim(), "other");
        assert_eq!(docked(&workspace, &mut cx), ["on other", "first"]);
    }

    /// Workspaces at `root` and at another repository, the first one's
    /// docked history opened on `opened` showing every branch.
    fn all_branches(
        cx: &mut TestAppContext,
        root: &Path,
        opened: &Path,
        other: &Path,
    ) -> (Entity<Workspace>, VisualTestContext) {
        let spaces = vec![
            Space::new("a".into(), root.to_path_buf()),
            Space::new("b".into(), other.to_path_buf()),
        ];
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1280., 1.);
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
            workspace.update(cx, |ws, cx| {
                ws.show_git_history(Folder::here(opened), window, cx);
                if let Some((_, view, _)) = &ws.sidebar_history {
                    view.update(cx, |view, cx| view.show(Scope::All, cx));
                }
            });
        });
        assert_eq!(docked(&workspace, &mut cx), ["on other", "first"]);
        (workspace, cx)
    }

    /// Repositories at `a`, which has a folder `sub`, and at `b`, both on
    /// `main` with a commit more on `other`.
    fn two_repositories(a: &Path, b: &Path) -> bool {
        if !repository(a, "first") || !repository(b, "other first") {
            return false;
        }
        for dir in [a, b] {
            let here = Folder::here(dir);
            git::run(&here, &["switch", "-q", "-c", "other"]).unwrap();
            commit(dir, "b.txt", "on other");
            git::run(&here, &["switch", "-q", "main"]).unwrap();
        }
        std::fs::create_dir(a.join("sub")).unwrap();
        true
    }

    fn switch_to_index(workspace: &Entity<Workspace>, index: usize, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.switch_workspace(index, window, cx))
        });
    }

    /// #1246: a workspace keeps the docked history's all-branches scope
    /// after switching to another workspace and coming back, also one rooted
    /// in a folder of the repository, whichever of the two it was opened on.
    #[gpui_kit::test]
    fn a_workspace_keeps_the_docked_historys_scope_across_a_switch(cx: &mut TestAppContext) {
        for (root, opened) in [("", ""), ("sub", "sub"), ("sub", "")] {
            let scratch = crate::TestDir::new();
            let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
            if !two_repositories(&a, &b) {
                return;
            }
            let (workspace, mut cx) = all_branches(cx, &a.join(root), &a.join(opened), &b);

            switch_to_index(&workspace, 1, &mut cx);
            assert_eq!(docked(&workspace, &mut cx), ["other first"]);
            switch_to_index(&workspace, 0, &mut cx);
            assert_eq!(
                docked(&workspace, &mut cx),
                ["on other", "first"],
                "rooted at {root:?}, opened on {opened:?}"
            );
        }
    }

    /// Leaving a workspace again before its docked history was read keeps
    /// the scope it had, not the one it starts with.
    #[gpui_kit::test]
    fn a_docked_history_left_unread_keeps_its_scope(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
        if !two_repositories(&a, &b) {
            return;
        }
        let a = git::toplevel(&Folder::here(&a)).unwrap();
        let (workspace, mut cx) = all_branches(cx, &a, &a, &b);
        for index in [1, 0, 1, 0] {
            switch_to_index(&workspace, index, &mut cx);
        }
        assert_eq!(docked(&workspace, &mut cx), ["on other", "first"]);
    }

    /// A docked history showing another repository is not read again for
    /// a commit from Changes in the sidebar's: it keeps what it listed.
    #[gpui_kit::test]
    fn a_docked_history_of_another_repository_is_not_read_again(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let (root, other) = (scratch.0.join("app"), scratch.0.join("other"));
        if !repository(&root, "first") || !repository(&other, "other first") {
            return;
        }
        let (workspace, mut cx) = workspace(cx, &root, &other, GitSection::Changes);
        assert_eq!(docked(&workspace, &mut cx), ["other first"]);

        commit(&other, "b.txt", "other second");
        std::fs::write(root.join("b.txt"), "b").unwrap();
        git::run(&Folder::here(&root), &["add", "b.txt"]).unwrap();
        commit_from_changes(&workspace, "second", &mut cx);
        assert_eq!(docked(&workspace, &mut cx), ["other first"]);
        let log = git::run(&Folder::here(&root), &["log", "--format=%s"]).unwrap();
        assert_eq!(log.lines().collect::<Vec<_>>(), ["second", "first"]);
    }

    /// #1246: the docked history's all-branches scope in one workspace is
    /// still shown when the user switches away and back to it.
    #[gpui_kit::test]
    fn all_branches_scope_survives_a_workspace_switch(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        let other = scratch.0.join("other");
        if !repository(&root, "first") || !repository(&other, "bee first") {
            return;
        }
        let here = Folder::here(&root);
        git::run(&here, &["switch", "-q", "-c", "side"]).unwrap();
        commit(&root, "side.txt", "on side");
        git::run(&here, &["switch", "-q", "main"]).unwrap();
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![
                Space::new("A".into(), root.clone()),
                Space::new("B".into(), other.clone()),
            ],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
            workspace.update(cx, |ws, cx| {
                ws.show_git_history(Folder::here(&root), window, cx)
            });
        });
        cx.update(|_, cx| {
            let history = workspace
                .read(cx)
                .sidebar_history
                .as_ref()
                .unwrap()
                .1
                .clone();
            history.update(cx, |view, cx| {
                view.show(crate::features::git::Scope::All, cx)
            });
        });
        cx.run_until_parked();
        assert!(
            docked(&workspace, &mut cx).iter().any(|s| s == "on side"),
            "all branches shows the side branch's commit"
        );
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.switch_workspace(1, window, cx)));
        cx.run_until_parked();
        assert_eq!(docked(&workspace, &mut cx), ["bee first"]);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.switch_workspace(0, window, cx)));
        cx.run_until_parked();
        assert!(
            docked(&workspace, &mut cx).iter().any(|s| s == "on side"),
            "back in A, all branches is still shown"
        );
    }

    /// `root` gains a `side` branch (and switches back to `main`).
    fn with_side_branch(root: &Path, subject: &str) {
        let here = Folder::here(root);
        git::run(&here, &["switch", "-q", "-c", "side"]).unwrap();
        commit(root, "side.txt", subject);
        git::run(&here, &["switch", "-q", "main"]).unwrap();
    }

    fn set_docked_scope(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        scope: crate::features::git::Scope,
    ) {
        cx.update(|_, cx| {
            let history = workspace
                .read(cx)
                .sidebar_history
                .as_ref()
                .unwrap()
                .1
                .clone();
            history.update(cx, |view, cx| view.show(scope, cx));
        });
    }

    fn show_history_at(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, folder: &Path) {
        let folder = Folder::here(folder);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.show_git_history(folder, window, cx))
        });
    }

    fn switch_to(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, index: usize) {
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.switch_workspace(index, window, cx))
        });
        cx.run_until_parked();
    }

    /// #1246/#1430 CR 4983054966: showing B's history while in A must not
    /// write B's shown scope into A when saving/switching away.
    #[gpui_kit::test]
    fn cross_workspace_history_scope_does_not_overwrite_the_shown_workspace(
        cx: &mut TestAppContext,
    ) {
        let scratch = crate::TestDir::new();
        let (root, other) = (scratch.0.join("app"), scratch.0.join("other"));
        if !repository(&root, "first") || !repository(&other, "bee first") {
            return;
        }
        with_side_branch(&root, "on side");
        with_side_branch(&other, "bee on side");
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![
                Space::new("A".into(), root.clone()),
                Space::new("B".into(), other.clone()),
            ],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        show_history_at(&workspace, &mut cx, &root);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        assert!(docked(&workspace, &mut cx).iter().any(|s| s == "on side"));
        switch_to(&workspace, &mut cx, 1);
        assert_eq!(docked(&workspace, &mut cx), ["bee first"]);
        switch_to(&workspace, &mut cx, 0);
        assert!(docked(&workspace, &mut cx).iter().any(|s| s == "on side"));
        // In A, open B's repository: B's own HEAD scope shows there.
        show_history_at(&workspace, &mut cx, &other);
        cx.run_until_parked();
        assert_eq!(docked(&workspace, &mut cx), ["bee first"]);
        // Switching/saving from here must capture B's scope for B, not A.
        switch_to(&workspace, &mut cx, 1);
        assert_eq!(docked(&workspace, &mut cx), ["bee first"]);
        switch_to(&workspace, &mut cx, 0);
        assert!(
            docked(&workspace, &mut cx).iter().any(|s| s == "on side"),
            "A still shows all branches after B's history was shown in A"
        );
    }

    /// #1246/#1430 CR 4983054951: a just-picked scope survives the shown
    /// workspace changing its root (capture must still find its owner).
    #[gpui_kit::test]
    fn history_scope_survives_a_root_change(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let (root, moved) = (scratch.0.join("app"), scratch.0.join("moved"));
        if !repository(&root, "first") || !repository(&moved, "moved first") {
            return;
        }
        with_side_branch(&root, "on side");
        with_side_branch(&moved, "on moved side");
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![Space::new("A".into(), root.clone())],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        show_history_at(&workspace, &mut cx, &root);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        assert!(docked(&workspace, &mut cx).iter().any(|s| s == "on side"));
        let target = moved.clone();
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.set_root(target, cx)));
        cx.run_until_parked();
        assert!(
            docked(&workspace, &mut cx)
                .iter()
                .any(|s| s == "on moved side"),
            "the just-picked all-branches scope survives the root change"
        );
    }

    /// #1430 CodeRabbit (body finding, 2026-12-21): moving an inactive
    /// workspace with the workspace set-root command replaces its root
    /// without remounting the docked history that still shows its old
    /// repository. A filter picked in that still-open old view afterwards
    /// must not be captured into the moved workspace's preference by Space
    /// ID at save/switch time; the preference captured before the move
    /// stands, and the moved workspace reopens with it at its new root.
    #[gpui_kit::test]
    fn moved_workspace_preference_is_not_written_by_the_still_open_old_view(
        cx: &mut TestAppContext,
    ) {
        let scratch = crate::TestDir::new();
        let (root, other, moved) = (
            scratch.0.join("app"),
            scratch.0.join("other"),
            scratch.0.join("moved"),
        );
        if !repository(&root, "first")
            || !repository(&other, "bee first")
            || !repository(&moved, "moved first")
        {
            return;
        }
        with_side_branch(&other, "bee on side");
        with_side_branch(&moved, "on moved side");
        // A main-only commit after `moved`'s `side` forked: Branch(side)
        // reads [on moved side, moved first] there, All reads all three.
        commit(&moved, "main.txt", "moved later");
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![
                Space::new("A".into(), root.clone()),
                Space::new("B".into(), other.clone()),
            ],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        // In A, open B's repository and pick its side branch; switching
        // away and back captures Branch(side) as B's preference.
        show_history_at(&workspace, &mut cx, &other);
        set_docked_scope(
            &workspace,
            &mut cx,
            crate::features::git::Scope::Branch("side".into()),
        );
        cx.run_until_parked();
        assert_eq!(docked(&workspace, &mut cx), ["bee on side", "bee first"]);
        switch_to(&workspace, &mut cx, 1);
        switch_to(&workspace, &mut cx, 0);
        show_history_at(&workspace, &mut cx, &other);
        cx.run_until_parked();
        assert_eq!(
            docked(&workspace, &mut cx),
            ["bee on side", "bee first"],
            "B's repository reopens at its captured side-branch scope"
        );
        // Move the inactive B with the supported set-root command: its
        // root changes in place, the docked view still shows the old
        // repository under B's recorded owner id.
        let target = moved.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let reply = ws.workspace_command(
                    gentle_core::workspace_commands::Command::SetRoot {
                        name: "B".into(),
                        root: target,
                    },
                    window,
                    cx,
                );
                assert!(reply.is_ok(), "{reply:?}");
            })
        });
        cx.run_until_parked();
        // A later filter selection in the still-open old view...
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        assert_eq!(docked(&workspace, &mut cx), ["bee on side", "bee first"]);
        // ...captured by the switch must not become B's preference: the
        // moved workspace keeps Branch(side) and reopens with it at its
        // new root, not All.
        switch_to(&workspace, &mut cx, 1);
        let stored = cx.update(|_, cx| workspace.read(cx).spaces[1].history_scope.clone());
        assert_eq!(
            stored,
            crate::features::git::Scope::Branch("side".into()),
            "the moved workspace keeps the preference captured before the move"
        );
        assert_eq!(
            docked(&workspace, &mut cx),
            ["on moved side", "moved first"],
            "the moved workspace reopens at its kept side-branch scope, not the old view's All"
        );
    }

    /// #1430 CodeRabbit (body finding, 2026-12-21 follow-up): when the
    /// inactive workspace moved by the set-root command later returns to
    /// the repository the still-open docked view shows, the suspended
    /// write binding must resume: a filter selected after the return is
    /// remembered for that workspace again, instead of being skipped
    /// until a switch recreates the dock. While the workspace is away
    /// its preference still stands (previous finding's test).
    #[gpui_kit::test]
    fn returned_workspace_history_preference_is_remembered_by_the_surviving_view(
        cx: &mut TestAppContext,
    ) {
        let scratch = crate::TestDir::new();
        let (root, other, moved) = (
            scratch.0.join("app"),
            scratch.0.join("other"),
            scratch.0.join("moved"),
        );
        if !repository(&root, "first")
            || !repository(&other, "bee first")
            || !repository(&moved, "moved first")
        {
            return;
        }
        with_side_branch(&other, "bee on side");
        // A main-only commit after `side` forked in B's repository: HEAD
        // reads [bee later, bee first], All reads all three, Branch(side)
        // reads [bee on side, bee first].
        commit(&other, "main.txt", "bee later");
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![
                Space::new("A".into(), root.clone()),
                Space::new("B".into(), other.clone()),
            ],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        // In A, open B's repository, pick side, and capture it as B's
        // preference by switching away and back.
        show_history_at(&workspace, &mut cx, &other);
        set_docked_scope(
            &workspace,
            &mut cx,
            crate::features::git::Scope::Branch("side".into()),
        );
        cx.run_until_parked();
        assert_eq!(docked(&workspace, &mut cx), ["bee on side", "bee first"]);
        switch_to(&workspace, &mut cx, 1);
        switch_to(&workspace, &mut cx, 0);
        show_history_at(&workspace, &mut cx, &other);
        cx.run_until_parked();
        let set_b_root =
            |workspace: &Entity<Workspace>, cx: &mut VisualTestContext, target: &Path| {
                let target = target.to_path_buf();
                cx.update(|window, cx| {
                    workspace.update(cx, |ws, cx| {
                        let reply = ws.workspace_command(
                            gentle_core::workspace_commands::Command::SetRoot {
                                name: "B".into(),
                                root: target,
                            },
                            window,
                            cx,
                        );
                        assert!(reply.is_ok(), "{reply:?}");
                    })
                });
                cx.run_until_parked();
            };
        let capture = |workspace: &Entity<Workspace>,
                       cx: &mut VisualTestContext,
                       expect: crate::features::git::Scope| {
            cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.capture_history_scope(cx)));
            let stored = cx.update(|_, cx| workspace.read(cx).spaces[1].history_scope.clone());
            assert_eq!(stored, expect);
        };
        // Move inactive B away, pick All in the still-open old view: the
        // suspended binding writes nothing (previous finding preserved).
        set_b_root(&workspace, &mut cx, &moved);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        capture(
            &workspace,
            &mut cx,
            crate::features::git::Scope::Branch("side".into()),
        );
        // Return B to the repository the surviving view shows; the view
        // is not remounted (still B's old repository on screen).
        set_b_root(&workspace, &mut cx, &other);
        assert_eq!(
            docked(&workspace, &mut cx),
            ["bee later", "bee on side", "bee first"],
            "the same docked view survived both moves"
        );
        // A filter selected after the return must be remembered again:
        // capture resumes for B, now that B roots at the view's folder.
        capture(&workspace, &mut cx, crate::features::git::Scope::All);
        switch_to(&workspace, &mut cx, 1);
        assert_eq!(
            docked(&workspace, &mut cx),
            ["bee later", "bee on side", "bee first"],
            "the returned workspace reopens at the post-return selection (All)"
        );
    }

    /// #1430 FrankiNarvaez (issuecomment-7935294089): a suspended capture
    /// must keep the original workspace identity. When the view's owner
    /// A moves off the folder the view shows, the first capture writes
    /// nothing (previous finding) but must not forget A: a second
    /// consecutive capture must not re-resolve the view to sibling B,
    /// still rooted at the original folder, and plant A's filter as
    /// B's preference. B's distinct preference (HEAD) stays unchanged
    /// across both saves, and A resumes capture when it returns.
    #[gpui_kit::test]
    fn suspended_capture_keeps_owner_and_never_rebinds_to_the_sibling_at_the_folder(
        cx: &mut TestAppContext,
    ) {
        let scratch = crate::TestDir::new();
        let (shown, root, moved) = (
            scratch.0.join("other"),
            scratch.0.join("app"),
            scratch.0.join("moved"),
        );
        if !repository(&shown, "bee first")
            || !repository(&root, "first")
            || !repository(&moved, "moved first")
        {
            return;
        }
        with_side_branch(&root, "on side");
        // A main-only commit after `side` forked: HEAD reads
        // [main later, first], All reads all three, Branch(side) reads
        // [on side, first].
        commit(&root, "main.txt", "main later");
        // Shown (index 0) is current; A (1) and sibling B (2) share the
        // original root. A docked history opened at that folder while
        // Shown is shown belongs to A, the first Space at its root.
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![
                Space::new("Shown".into(), shown.clone()),
                Space::new("A".into(), root.clone()),
                Space::new("B".into(), root.clone()),
            ],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        show_history_at(&workspace, &mut cx, &root);
        set_docked_scope(
            &workspace,
            &mut cx,
            crate::features::git::Scope::Branch("side".into()),
        );
        cx.run_until_parked();
        assert_eq!(docked(&workspace, &mut cx), ["on side", "first"]);
        let stored = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext, index: usize| {
            cx.update(|_, cx| workspace.read(cx).spaces[index].history_scope.clone())
        };
        let capture = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.capture_history_scope(cx)))
        };
        let set_a_root =
            |workspace: &Entity<Workspace>, cx: &mut VisualTestContext, target: &Path| {
                let target = target.to_path_buf();
                cx.update(|window, cx| {
                    workspace.update(cx, |ws, cx| {
                        let reply = ws.workspace_command(
                            gentle_core::workspace_commands::Command::SetRoot {
                                name: "A".into(),
                                root: target,
                            },
                            window,
                            cx,
                        );
                        assert!(reply.is_ok(), "{reply:?}");
                    })
                });
                cx.run_until_parked();
            };
        // Capture A's Branch(side) preference before the move; sibling
        // B at the same root keeps its own HEAD preference.
        capture(&workspace, &mut cx);
        assert_eq!(
            stored(&workspace, &mut cx, 1),
            crate::features::git::Scope::Branch("side".into()),
            "A's captured preference before the move"
        );
        assert_eq!(
            stored(&workspace, &mut cx, 2),
            crate::features::git::Scope::Head,
            "B's distinct preference before the move"
        );
        // Move inactive A away under the still-open view and pick All
        // in it: two consecutive captures (saves) while A is away.
        set_a_root(&workspace, &mut cx, &moved);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        capture(&workspace, &mut cx);
        assert_eq!(
            stored(&workspace, &mut cx, 1),
            crate::features::git::Scope::Branch("side".into()),
            "first save after the move writes nothing to A"
        );
        assert_eq!(
            stored(&workspace, &mut cx, 2),
            crate::features::git::Scope::Head,
            "first save after the move writes nothing to B"
        );
        capture(&workspace, &mut cx);
        assert_eq!(
            stored(&workspace, &mut cx, 1),
            crate::features::git::Scope::Branch("side".into()),
            "second save after the move still writes nothing to A"
        );
        assert_eq!(
            stored(&workspace, &mut cx, 2),
            crate::features::git::Scope::Head,
            "second save must not rebind the suspended view to B at the folder"
        );
        // A returns to the folder the view shows: capture resumes for
        // A (writing the post-return selection), still never for B.
        set_a_root(&workspace, &mut cx, &root);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        capture(&workspace, &mut cx);
        assert_eq!(
            stored(&workspace, &mut cx, 1),
            crate::features::git::Scope::All,
            "A resumes capture after returning to the folder"
        );
        assert_eq!(
            stored(&workspace, &mut cx, 2),
            crate::features::git::Scope::Head,
            "B's preference is unchanged throughout"
        );
        switch_to(&workspace, &mut cx, 1);
        assert_eq!(
            docked(&workspace, &mut cx),
            ["main later", "on side", "first"],
            "A reopens at the resumed All selection"
        );
    }

    /// #1246/#1430 architecture finding: two Spaces at the same root keep
    /// separate history scopes (owner is the Space, not the first root match).
    #[gpui_kit::test]
    fn same_root_workspaces_keep_separate_history_scopes(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let root = scratch.0.join("app");
        if !repository(&root, "first") {
            return;
        }
        with_side_branch(&root, "on side");
        // A main-only commit after `side` forked: HEAD reads
        // [main later, first], All reads [main later, on side, first] and
        // Branch(side) reads [on side, first] \u{2014} three distinguishable
        // subject lists, so a forgotten specific-branch scope cannot pass
        // as either HEAD (the checked-out `main` normalizes Branch(main)
        // to HEAD in git/log.rs) or All.
        commit(&root, "main.txt", "main later");
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![
                Space::new("A".into(), root.clone()),
                Space::new("B".into(), root.clone()),
            ],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        show_history_at(&workspace, &mut cx, &root);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        assert!(docked(&workspace, &mut cx).iter().any(|s| s == "on side"));
        switch_to(&workspace, &mut cx, 1);
        assert_eq!(
            docked(&workspace, &mut cx),
            ["main later", "first"],
            "the second Space at the same root starts at its own HEAD, not A's All"
        );
        set_docked_scope(
            &workspace,
            &mut cx,
            crate::features::git::Scope::Branch("side".into()),
        );
        cx.run_until_parked();
        assert_eq!(
            docked(&workspace, &mut cx),
            ["on side", "first"],
            "the second Space shows its picked side branch, not HEAD or All"
        );
        switch_to(&workspace, &mut cx, 0);
        assert!(
            docked(&workspace, &mut cx).iter().any(|s| s == "on side")
                && docked(&workspace, &mut cx)
                    .iter()
                    .any(|s| s == "main later")
                && docked(&workspace, &mut cx).iter().any(|s| s == "first"),
            "A still shows all branches after B chose a branch scope"
        );
        switch_to(&workspace, &mut cx, 1);
        assert_eq!(
            docked(&workspace, &mut cx),
            ["on side", "first"],
            "the second Space keeps its own side-branch scope, distinguishable from HEAD and A's All"
        );
    }

    /// #1246/#1430 T4 finding 1: a remote repository where the shown
    /// workspace's remembered branch does not exist reads as HEAD; that
    /// fallback must not overwrite the local scope when the local
    /// history is reopened.
    #[gpui_kit::test]
    fn remote_history_fallback_does_not_overwrite_the_local_scope(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let (root, far) = (scratch.0.join("app"), scratch.0.join("far"));
        if !repository(&root, "first") || !repository(&far, "far first") {
            return;
        }
        with_side_branch(&root, "on side");
        let (workspace, mut cx) = super::super::render::tests::drawn_workspaces(
            cx,
            vec![Space::new("A".into(), root.clone())],
            0,
            1280.,
            1.,
        );
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        show_history_at(&workspace, &mut cx, &root);
        set_docked_scope(
            &workspace,
            &mut cx,
            crate::features::git::Scope::Branch("side".into()),
        );
        cx.run_until_parked();
        assert!(docked(&workspace, &mut cx).iter().any(|s| s == "on side"));
        // The same repository on another machine, which has no `side`:
        // a played machine whose folders are this repository's paths.
        // Its read resolves the inherited branch scope to HEAD (the
        // fallback `git::log` tests cover); show that resolved scope
        // directly, then reopen the local history in the same breath,
        // as returning to the local tab does.
        let (machine, _heard) = git::tests::played_machine(true);
        let remote = Folder::on(machine, &far);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.show_git_history(remote, window, cx);
                let view = ws.sidebar_history.as_ref().unwrap().1.clone();
                view.update(cx, |view, cx| {
                    view.show(crate::features::git::Scope::Head, cx)
                });
                ws.show_git_history(Folder::here(&root), window, cx);
            })
        });
        cx.run_until_parked();
        assert!(
            docked(&workspace, &mut cx).iter().any(|s| s == "on side"),
            "the local branch scope survives the remote HEAD fallback"
        );
    }

    /// #1246/#1430 T4 finding 2: a docked history created before any
    /// workspace existed is ownerless; creating the first workspace
    /// (rooted elsewhere) must not capture its scope for that workspace.
    #[gpui_kit::test]
    fn ownerless_history_scope_is_not_captured_into_the_first_workspace(cx: &mut TestAppContext) {
        let scratch = crate::TestDir::new();
        let (root, other) = (scratch.0.join("app"), scratch.0.join("other"));
        if !repository(&root, "first") || !repository(&other, "bee first") {
            return;
        }
        with_side_branch(&root, "on side");
        with_side_branch(&other, "bee on side");
        let (workspace, mut cx) = drawn_workspace(cx, None::<Space>, 1280., 1.);
        cx.update(|window, cx| {
            crate::features::files::init(cx);
            crate::app::integration::attach_sidebar(&workspace, window, cx);
        });
        show_history_at(&workspace, &mut cx, &root);
        set_docked_scope(&workspace, &mut cx, crate::features::git::Scope::All);
        cx.run_until_parked();
        assert!(docked(&workspace, &mut cx).iter().any(|s| s == "on side"));
        let target = other.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.create_workspace(None, target, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(
            docked(&workspace, &mut cx),
            ["bee first"],
            "the first workspace opens at its own HEAD, not the ownerless All"
        );
    }
}

/// S50: the right tool yields to the conversation in a narrow window.
#[cfg(test)]
mod narrow_window_tests {
    use gpui_kit::{
        AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size,
    };

    use super::super::command_center::tests::{act, nodes, restored};
    use super::super::{LayoutTool, Workspace};

    /// A window with an agent's tab and Files on since the launch: the
    /// default, with nobody asking for it.
    fn with_files(
        on: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext, crate::TestDir) {
        let folder = crate::TestDir::new();
        let root = folder.0.clone();
        let (workspace, mut cx, _) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            crate::features::files::init(cx);
            ws.sidebar =
                Some(cx.new(|cx| crate::features::files::FileTreeView::new(root, window, cx)));
            ws.activate(0, window, cx);
            ws.sidebar_visible = on;
        });
        (workspace, cx, folder)
    }

    #[derive(Debug, PartialEq)]
    enum Shown {
        Docked,
        Over,
        No,
    }

    fn at(width: f32, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Shown {
        cx.simulate_resize(size(px(width), px(800.)));
        act(workspace, cx, |_, _, _| ());
        let over = !nodes("close-responsive-tool", cx).is_empty();
        match (cx.debug_bounds("files-sidebar-panel").is_some(), over) {
            (true, false) => Shown::Docked,
            (false, true) => Shown::Over,
            (false, false) => Shown::No,
            both => panic!("docked and over the panes at once: {both:?}"),
        }
    }

    fn saved(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        workspace.read_with(cx, |ws, cx| ws.snapshot(cx).sidebar)
    }

    fn close(cx: &mut VisualTestContext) {
        let button = cx.debug_bounds("close-responsive-tool").expect("a way out");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn a_tool_with_no_room_yields_and_comes_back(cx: &mut TestAppContext) {
        let (workspace, mut cx, _folder) = with_files(true, cx);
        // Launched narrow, and narrowed from a window that had room.
        for width in [540., 700., 1440., 700., 540., 1440.] {
            let expected = if width == 1440. {
                Shown::Docked
            } else {
                Shown::No
            };
            assert_eq!(at(width, &workspace, &mut cx), expected, "{width}");
            assert!(saved(&workspace, &mut cx), "{width}: the preference stays");
        }
        // Also one turned on by hand while there was room.
        for _ in 0..2 {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.toggle_sidebar(window, cx)
            });
        }
        assert_eq!(at(1440., &workspace, &mut cx), Shown::Docked);
        assert_eq!(at(700., &workspace, &mut cx), Shown::No);
    }

    /// The keyboard was in it: the pane has it, not what isn't drawn any more.
    #[gpui_kit::test]
    fn a_tool_that_yields_gives_the_keyboard_back(cx: &mut TestAppContext) {
        let (workspace, mut cx, _folder) = with_files(true, cx);
        assert_eq!(at(1440., &workspace, &mut cx), Shown::Docked);
        act(&workspace, &mut cx, |ws, window, cx| {
            let files = ws.sidebar.clone().unwrap();
            files.update(cx, |files, cx| files.focus_files(window, cx));
        });
        let held = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
            act(workspace, cx, |ws, window, cx| {
                let agent = ws.active_session().unwrap();
                let pane = agent.read(cx).keyboard_target(cx);
                let files = ws.right_sidebar_focus.contains_focused(window, cx);
                (files, pane.is_focused(window))
            })
        };
        assert_eq!(held(&workspace, &mut cx), (true, false));
        assert_eq!(at(700., &workspace, &mut cx), Shown::No);
        assert_eq!(held(&workspace, &mut cx), (false, true));
        assert!(saved(&workspace, &mut cx), "the preference stays");
        // It takes nothing from the pane when it comes back.
        assert_eq!(at(1440., &workspace, &mut cx), Shown::Docked);
        assert_eq!(held(&workspace, &mut cx), (false, true));
    }

    #[gpui_kit::test]
    fn a_tool_asked_for_with_no_room_shows_until_it_is_closed(cx: &mut TestAppContext) {
        type Ask = fn(&mut Workspace, &mut super::Window, &mut super::Context<Workspace>);
        let asks: [(&str, Ask); 4] = [
            ("its shortcut", |ws, window, cx| {
                ws.request_sidebar(window, cx)
            }),
            ("its rail button", |ws, window, cx| {
                ws.select_right_tool(LayoutTool::Files, window, cx)
            }),
            ("Focus files", |ws, window, cx| {
                ws.reveal_right_tool(LayoutTool::Files, window, cx)
            }),
            ("the rail's toggle", |ws, window, cx| {
                ws.toggle_rail_panels(window, cx)
            }),
        ];
        for on in [true, false] {
            let (workspace, mut cx, _folder) = with_files(on, cx);
            for (what, ask) in asks {
                let what = format!("{what}, on before: {on}");
                assert_eq!(at(700., &workspace, &mut cx), Shown::No, "{what}");
                act(&workspace, &mut cx, ask);
                assert_eq!(at(700., &workspace, &mut cx), Shown::Over, "{what}");
                close(&mut cx);
                assert_eq!(at(700., &workspace, &mut cx), Shown::No, "{what}");
                assert_eq!(saved(&workspace, &mut cx), on, "{what}: as it was");
                let wide = if on { Shown::Docked } else { Shown::No };
                assert_eq!(at(1440., &workspace, &mut cx), wide, "{what}");
            }
        }
    }

    /// What closes it with the keyboard is what opened it.
    #[gpui_kit::test]
    fn the_shortcut_closes_the_tool_it_opened_over_the_panes(cx: &mut TestAppContext) {
        let (workspace, mut cx, _folder) = with_files(true, cx);
        at(700., &workspace, &mut cx);
        for expected in [Shown::Over, Shown::No, Shown::Over] {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.request_sidebar(window, cx)
            });
            assert_eq!(at(700., &workspace, &mut cx), expected);
            assert!(saved(&workspace, &mut cx));
        }
    }
}

#[cfg(test)]
mod memory_follow_tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::super::{
        Space, Workspace, render::tests::drawn_workspaces, tab_panel::tests::space_with,
    };

    /// The folder the docked Memory reads for once the workspace synced it,
    /// with the loads it starts dropped before they ask Engram.
    fn shown(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            workspace.update(cx, |ws, cx| {
                ws.ensure_sidebar_memory(window, cx);
                ws.sync_docked(window, cx);
                let memory = ws.sidebar_memory.as_ref().unwrap().0.clone();
                memory.update(cx, |memory, _| memory.without_engram());
                memory.read(cx).folder().path().to_path_buf()
            })
        })
    }

    /// #767: the docked Memory reads the folder the focused tab works in, as
    /// the Memory screen does, not the folder it was opened on.
    #[gpui_kit::test]
    fn docked_memory_follows_the_folder_the_focused_tab_works_in(cx: &mut TestAppContext) {
        let empty = std::env::temp_dir().join("gentle-memory-follow-empty");
        // `app`'s only tab works in `/x`; `empty` has no tab.
        let spaces = vec![
            space_with("app", &[1]),
            Space::new("empty".into(), empty.clone()),
        ];
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 1, 1280., 1.);
        assert_eq!(shown(&workspace, &mut cx), empty, "no tab: the root");

        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.switch_workspace(0, window, cx);
                ws.focus_active(window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(shown(&workspace, &mut cx), Path::new("/x"));

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.switch_workspace(1, window, cx)));
        cx.run_until_parked();
        assert_eq!(shown(&workspace, &mut cx), empty, "back to the empty one");
    }

    /// S14: the docked Memory reads again each time it comes back on screen,
    /// from another tool or from a closed sidebar, and only then.
    #[gpui_kit::test]
    fn docked_memory_reads_again_when_it_is_shown_again(cx: &mut TestAppContext) {
        use super::super::LayoutTool;
        use gpui_kit::{Context, Window};
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        // Whether drawing after `act` made it read; that read never leaves.
        let mut reads = |act: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| act(ws, window, cx));
                let _ = window.draw(cx);
                let memory = workspace.read(cx).sidebar_memory.as_ref().unwrap();
                let memory = memory.0.clone();
                memory.update(cx, |memory, _| {
                    let loading = memory.loading();
                    memory.without_engram();
                    loading
                })
            })
        };
        let memory: fn(&mut Workspace, &mut Window, &mut Context<Workspace>) =
            |ws, window, cx| ws.select_right_tool(LayoutTool::Engram, window, cx);
        assert!(reads(memory), "opened");
        assert!(!reads(|_, _, cx| cx.notify()), "drawn again");
        assert!(!reads(|ws, window, cx| {
            ws.select_right_tool(LayoutTool::Agents, window, cx)
        }));
        assert!(reads(memory), "back from another tool");
        assert!(!reads(|ws, window, cx| ws.toggle_sidebar(window, cx)));
        assert!(
            reads(|ws, window, cx| ws.toggle_sidebar(window, cx)),
            "open again"
        );
    }
}
