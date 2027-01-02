//! Named workspaces: create, switch, rename, delete, branch switching.

use super::*;
use crate::shared::language;
use gentle_core::workspaces::WorkspaceOrder;

impl Workspace {
    /// The shown workspace; `None` before the first one is created (no saved
    /// workspace and no folder at launch: the explorer asks for one).
    pub(super) fn space(&self) -> Option<&Space> {
        self.spaces.get(self.current)
    }

    pub(super) fn space_mut(&mut self) -> Option<&mut Space> {
        self.spaces.get_mut(self.current)
    }

    /// With no workspace open a new tab has no folder: the explorer opens
    /// (unless it already shows) to choose one. Whether there was none.
    pub(super) fn ask_for_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.spaces.is_empty() {
            return false;
        }
        if !matches!(self.overlay, Some((Overlay::Explorer(_), _))) {
            self.open_explorer(window, cx);
        }
        true
    }

    pub(super) fn push_space(&mut self, name: Option<String>, root: PathBuf, cx: &App) -> usize {
        let base = name.unwrap_or_else(|| ui::split_path(&root).1);
        let name = workspaces::unique_name(self.spaces.iter().map(|s| s.name.as_str()), &base);
        let space = Space::new(name, root);
        // The id-keyed order freeze needs no call: a key that comes is
        // appended at the end of the frozen rows, in arrival order, by
        // the replay itself. The grouped sections freeze, keyed by the
        // workspace's id the same way: it appends to the end of the
        // section its status puts it in — classified as `group_keys`
        // would, with the workspace already in the list so the agents
        // its folder already runs list under it: a detached session
        // working there puts it in Working, the section the fresh ones
        // would draw it in, not always a fresh workspace's Idle.
        self.spaces.push(space);
        let index = self.spaces.len() - 1;
        let status = self
            .group_keys(cx)
            .last()
            .map(|key| key.status)
            .unwrap_or(gentle_core::workspace_groups::GroupStatus::Idle);
        self.grouped_view.arrived(status, self.spaces[index].id);
        // The list changed: a keyboard cycle's captured order no longer
        // describes it.
        self.workspace_cycle = None;
        index
    }

    /// What a launch shows once the saved workspaces are restored: the one
    /// rooted at `folder` (the command-line argument, created when new),
    /// else the one shown last; `prompt` opens in a new agent tab there.
    /// With neither, the Command center shows and no tab is opened, so no
    /// agent starts. With neither a saved workspace nor a folder none is
    /// created: the Command center asks for one once it is needed (a prompt
    /// opens in the launch folder, which becomes the first workspace).
    pub(super) fn show_launch(
        &mut self,
        folder: Option<PathBuf>,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if folder.is_none() && prompt.is_none() {
            self.show_command_center(window, cx);
        }
        let target = match folder {
            Some(folder) => match self.spaces.iter().position(|s| s.root == folder) {
                Some(index) => index,
                None => self.push_space(None, folder, cx),
            },
            None if self.spaces.is_empty() => {
                if let Some(prompt) = prompt {
                    let root = self.root();
                    self.open_tab(PaneKind::Agent, root, Some(prompt), None, window, cx);
                }
                return;
            }
            None => self.current,
        };
        self.current = target;
        if let Some(prompt) = prompt {
            let root = self.spaces[target].root.clone();
            self.open_tab(PaneKind::Agent, root, Some(prompt), None, window, cx);
        } else if self.home.is_none() {
            let active = self.spaces[target].active;
            self.activate(active, window, cx);
        }
        self.spaces[target].last_active = workspaces::now();
        self.remember_folder(self.spaces[target].root.clone());
    }

    /// `root` was opened or closed as a workspace: it heads the recent
    /// folders (saved with the workspaces).
    fn remember_folder(&mut self, root: PathBuf) {
        gentle_core::workspaces::remember_folder(
            &mut self.recent_folders,
            workspaces::root_key(root),
        );
    }

    /// The user removed `folder` from the recent folders: it isn't offered
    /// again until it is opened or closed as a workspace. `folder` is the
    /// stored entry and is matched as is: canonicalizing it could pick a
    /// different entry (a symlink to another remembered folder).
    pub(super) fn forget_folder(&mut self, folder: &Path, cx: &mut Context<Self>) {
        gentle_core::workspaces::forget_folder(&mut self.recent_folders, folder);
        self.schedule_save(cx);
        cx.notify();
    }

    /// The recent folders that still exist, most recent first, checked off
    /// the UI thread. One gone from disk stays remembered (an unplugged drive
    /// may come back).
    pub(super) fn recent_folders(&self, cx: &App) -> Task<Vec<PathBuf>> {
        let remembered = self.recent_folders.clone();
        cx.background_executor()
            .spawn(async move { workspaces::existing_folders(remembered) })
    }

    /// [`Self::recent_folders`] without those a workspace is open at: the
    /// palette lists the open workspaces already.
    pub(super) fn recent_folders_without_workspace(&self, cx: &App) -> Task<Vec<PathBuf>> {
        let remembered = self.recent_folders.clone();
        let roots = self.spaces.iter().map(|space| space.root.clone()).collect();
        cx.background_executor().spawn(async move {
            workspaces::without_workspace(workspaces::existing_folders(remembered), roots)
        })
    }

    /// A click on a workspace's row: switch to it; when it is the shown one
    /// while a machine is selected, make it the selection again. A tab of
    /// this computer comes back when it has one, and the keyboard returns
    /// to the window, so ⌘O, ⌘T and the other shortcuts act here.
    pub(super) fn select_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index != self.current {
            self.switch_workspace(index, window, cx);
            return;
        }
        let space = &self.spaces[index];
        let shown_remote = space
            .tabs
            .get(space.active)
            .is_some_and(|tab| self.tab_machine(&tab.state, cx).is_some());
        let local = space
            .tabs
            .iter()
            .rposition(|tab| self.tab_machine(&tab.state, cx).is_none());
        match local {
            Some(local) if shown_remote => self.activate(local, window, cx),
            _ if self.home.is_some() => self.switch_workspace(index, window, cx),
            _ => self.focus_active(window, cx),
        }
        self.selected_machine = None;
        cx.notify();
    }

    pub(super) fn switch_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces.len() {
            return;
        }
        self.close_popups(window, cx);
        // Selection belongs to the shown workspace; it does not survive a switch.
        self.clear_tab_selection(cx);
        // A rename left by switching keeps its name, like a blur.
        self.finish_workspace_rename(true, window, cx);
        let changed = index != self.current;
        // Another switch (a click, the palette, workspace N) ends a run of
        // Next / Previous: the next step starts a new one from the order
        // drawn then.
        self.workspace_cycle = None;
        self.current = index;
        self.home = None;
        if !self.spaces[index].tabs.is_empty() {
            let active = self.spaces[index].active;
            self.activate(active, window, cx);
        } else {
            // An empty workspace has no pane to own the keyboard: keep the
            // root handle focused so the window-level shortcuts stay
            // reachable there.
            self.focus_active(window, cx);
            // It is the selection now, not a machine.
            self.selected_machine = None;
        }
        self.record_workspace_visit(index);
        if changed {
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[index].root.clone()));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn record_workspace_visit(&mut self, index: usize) {
        self.spaces[index].last_active = workspaces::now();
        self.remember_folder(self.spaces[index].root.clone());
    }

    /// Select for a guarded create. Persist the live snapshot on the UI thread
    /// before changing focus, notifying observers, or touching tabs. The
    /// atomic store leaves the old catalog on disk if the save fails.
    pub(super) fn save_workspace_selection(
        &mut self,
        index: usize,
        appended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let previous = self.current;
        let last_active = self.spaces[index].last_active;
        let recent_folders = self.recent_folders.clone();
        self.current = index;
        self.record_workspace_visit(index);
        if let Err(error) = workspaces::save(&self.snapshot(cx)) {
            self.current = previous;
            self.recent_folders = recent_folders;
            if appended {
                // `push_space` told the grouped freeze about it.
                if let Some(space) = self.spaces.pop() {
                    self.grouped_view.removed(space.id);
                }
            } else {
                self.spaces[index].last_active = last_active;
            }
            return Err(error);
        }

        // Like any other switch, it ends a run of Next / Previous.
        self.workspace_cycle = None;
        self.close_popups(window, cx);
        self.clear_tab_selection(cx);
        self.selected_machine = None;
        self.home = None;
        self.dismiss_floating_terminal(cx);
        // A native tab activation can start a restored agent or terminal.
        // Leave those tabs dormant until the Desktop user opens one.
        if appended
            && self.spaces.len() == 1
            && matches!(self.overlay, Some((Overlay::Explorer(_), _)))
        {
            self.close_overlay(window, cx);
        } else if self.overlay.is_none()
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx)
        {
            self.focus_active(window, cx);
        }
        if appended || index != previous {
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[index].root.clone()));
        }
        // An open switcher lists a new workspace and moves its current mark
        // at once, as after `create_workspace`.
        self.refresh_open_switcher(cx);
        cx.notify();
        Ok(())
    }

    /// Next / previous workspace in the order the keyboard walks — the
    /// drawn sections' own skipping the folded ones and the rows a search
    /// hides while Group by: Status, the project groups' drawn order with
    /// Group by: None ([`Self::keyboard_workspace_walk`]) — wrapping
    /// around; with zero or one workspace nothing changes. A run of them walks the
    /// order drawn when the run began: a visit updates the stamps the
    /// sorted orders read, so each step would otherwise re-sort the list
    /// it is walking (under Last activity, Next, Next would bounce
    /// between two workspaces and never reach the third). Any other
    /// switch, a change in the workspace list, in who belongs to a
    /// project group, in the order or Group by setting or in any tab's
    /// activity (a message sent or a reply finishing anywhere) ends the
    /// run — and so does anything that changes what
    /// is drawn: a fold or a compact switch (the toggle, a layout
    /// preset, or the window crossing the width that swaps the panel
    /// for the rail), and a switch between the horizontal strip and
    /// the vertical sidebar. While grouped, a change in the sidebar
    /// query or in the navigator presentation ends the run at the
    /// step, from the live query and the live presentation — the search filters the rows
    /// the grouped walk holds (and its lifting folds sections again),
    /// a placement or width switch changes the order the run holds,
    /// and the step can arrive before the frame that paints the
    /// change. The step also rechecks the rows the walk holds: an
    /// unchanged query can leave different rows — a tab or a session
    /// arriving behind the run, a title changing — so the walk is
    /// rebuilt when its rows changed, keeping the captured order
    /// when they are the same rows. The same recheck covers the
    /// grouped order beyond the rows: the run captures the drawn
    /// section each of its rows sits in when it began, and every step
    /// keeps that capture — a row whose agents moved it between
    /// sections rebuilds the walk too, the sections' order changed
    /// though the rows did not, while a visit's stamps, which only
    /// re-sort a section's rows, leave the captured order holding.
    /// A visit never moves a row between sections itself: its
    /// restored tab building keeps the visited workspace in the
    /// section its session's server tone gives — the pane the visit
    /// builds carries idle flags, and the tone classifies a served
    /// pane for its whole life
    /// ([`Workspace::space_group_status`]) — so a section change is
    /// always an outside one, and the capture the run began with
    /// survives every step of it.
    /// A workspace the walk doesn't hold — its section folded, its rows
    /// not on screen — is still left: the step nearest in the direction
    /// asked is taken ([`Workspace::step_from_folded`]).
    /// Under Manual no visit moves a row, grouped or not, so every step
    /// reads the order drawn now and no run is kept.
    pub(super) fn step_workspace(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sorted = workspace_order::choice(cx) != WorkspaceOrder::Manual;
        // The run ends when the live query or the live navigator
        // presentation differs from the one it began under — decided
        // here, not at the paint of the change: a step can arrive
        // before the frame that paints it.
        let query = self.sidebar_query(cx);
        let presentation = self.navigator_presentation(window, cx);
        let (live, live_sections) = self.keyboard_workspace_walk(window, cx);
        let (drawn, sections) = match self.workspace_cycle.take().filter(|_| sorted) {
            Some((walked, began_sections, began, began_under))
                if began == query && began_under == presentation =>
            {
                // An unchanged query and presentation do not promise
                // the same rows: a tab or a detached session arriving
                // behind the run, a title changing, can bring a row the
                // search hid back or take a drawn one away. The walk is
                // rebuilt when its rows changed; the same rows keep
                // the captured order, so the stamps a visit updates
                // never re-sort the run under Last activity.
                let same_rows = {
                    let mut held = walked.clone();
                    let mut rows = live.clone();
                    held.sort_unstable();
                    rows.sort_unstable();
                    held == rows
                };
                // The same rows do not promise the same grouped order
                // either: a row's agents changing state moves it
                // between sections — and with it the order the
                // sections draw — without changing which rows draw,
                // so the drawn sections the run captured are compared
                // the same way, as pairs no visit's stamp rewrites.
                let same_sections = {
                    let mut held = began_sections.clone();
                    let mut rows = live_sections.clone();
                    held.sort_unstable_by_key(|&(index, _)| index);
                    rows.sort_unstable_by_key(|&(index, _)| index);
                    held == rows
                };
                if same_rows && same_sections {
                    (walked, began_sections)
                } else {
                    (live, live_sections)
                }
            }
            _ => (live, live_sections),
        };
        // The current workspace may sit in a folded section, its rows not
        // on screen: the walk still leaves it, to the drawn workspace
        // nearest in the direction asked.
        let next = match drawn.iter().position(|&index| index == self.current) {
            Some(at) => gentle_core::workspaces::step(&vec![true; drawn.len()], at, forward)
                .and_then(|next| drawn.get(next).copied()),
            None => self.step_from_folded(&drawn, forward, cx),
        };
        let Some(index) = next else {
            return;
        };
        self.workspace_cycle = sorted.then_some((drawn, sections, query, presentation));
        // The switch commits an open Project group field. Commit it here
        // first: a membership it changes ends the run.
        if self
            .workspace_rename
            .as_ref()
            .is_some_and(|rename| rename.project_group)
        {
            self.finish_workspace_rename(true, window, cx);
        }
        let run = self.workspace_cycle.take();
        self.switch_workspace(index, window, cx);
        // The switch above ends the run; this step keeps it going, with
        // the sections it began with — a visit never moves a row between
        // sections itself, so the capture still describes what the next
        // step draws.
        self.workspace_cycle = run;
    }

    /// Workspace indexes in the order the sidebar draws them while the
    /// workspace order applies: the drawn order (the setting and the
    /// freeze give it) with each project group's members together, at
    /// its first member's place in it. Next / Previous workspace and
    /// workspace N walk it with Group by: None — while Group by: Status
    /// the status sections replace the project layout
    /// ([`Self::step_workspace`], [`Self::go_to_workspace`]).
    pub(super) fn drawn_sidebar_order(&self, cx: &App) -> Vec<usize> {
        let drawn = self.drawn_workspace_order(cx);
        gentle_core::workspaces::sidebar_order(
            drawn
                .iter()
                .map(|&index| self.spaces[index].project_group.as_deref()),
        )
        .into_iter()
        .map(|at| drawn[at])
        .collect()
    }

    /// Workspace indexes in the order the plain list gives them, the
    /// workspace order setting aside: a project group's members
    /// together, at its first member's place. A drop moves in it.
    pub(super) fn workspace_sidebar_order(&self) -> Vec<usize> {
        gentle_core::workspaces::sidebar_order(
            self.spaces
                .iter()
                .map(|space| space.project_group.as_deref()),
        )
    }

    /// Workspace `n` (1-based) in the order the keyboard walks — the
    /// drawn sections' own while Group by: Status, the project groups'
    /// drawn order with Group by: None
    /// ([`Self::keyboard_workspace_order`]); 9 is the last one. Nothing
    /// happens when there is no such workspace.
    pub(super) fn go_to_workspace(
        &mut self,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drawn = self.keyboard_workspace_order(window, cx);
        let index = if n == 9 {
            drawn.len().saturating_sub(1)
        } else {
            n.saturating_sub(1)
        };
        if let Some(&workspace) = drawn.get(index) {
            self.switch_workspace(workspace, window, cx);
        }
    }

    pub(super) fn create_workspace(
        &mut self,
        name: Option<String>,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The first workspace is at the index shown before it existed, so
        // switching to it is no change: the Files sidebar, rooted at the
        // launch folder until now, is told here.
        let first = self.spaces.is_empty();
        let index = self.push_space(name.filter(|n| !n.trim().is_empty()), root, cx);
        self.switch_workspace(index, window, cx);
        if first {
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[index].root.clone()));
        }
        // An open switcher lists the new workspace at once, appended at
        // the end of its rows, instead of waiting for the next activity
        // refresh.
        self.refresh_open_switcher(cx);
        // The switch to the new workspace moved the keyboard to its pane;
        // an open switcher takes it back — its inline rename when one
        // runs, its search otherwise — without resetting its category,
        // query or selection, so the person's keys keep reaching the rows.
        if let Some((Overlay::Palette(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.refocus(window, cx));
        }
    }

    /// A new empty workspace at `root`, behind what is shown: its place.
    pub(super) fn add_workspace(
        &mut self,
        name: Option<String>,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) -> usize {
        let index = self.push_space(name, root, cx);
        self.record_workspace_visit(index);
        // The first one is the shown one, as in `create_workspace`.
        if self.spaces.len() == 1 {
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[index].root.clone()));
        }
        self.schedule_save(cx);
        cx.notify();
        index
    }

    /// The place of the workspace rooted at `folder`, created empty when
    /// there's none: [`Self::show_folder`], without showing it.
    pub(super) fn workspace_at(&mut self, folder: PathBuf, cx: &mut Context<Self>) -> usize {
        let folder = workspaces::root_key(folder);
        match workspaces::find_root(self.spaces.iter().map(|s| &s.root), &folder) {
            Some(index) => index,
            None => self.add_workspace(None, folder, cx),
        }
    }

    /// Open a new tab in a specific workspace, using its root rather than
    /// the working directory of a previously focused agent.
    pub(super) fn open_workspace_tab(
        &mut self,
        index: usize,
        kind: PaneKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get_mut(index) else {
            return;
        };
        space.sidebar_expanded = true;
        let root = space.root.clone();
        if index != self.current {
            self.switch_workspace(index, window, cx);
        }
        self.open_tab(kind, root, None, None, window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Point the shown workspace at another folder: the sidebar re-roots on
    /// [`WorkspaceEvent::RootChanged`] and new tabs open there. Open tabs
    /// keep their own folders.
    pub(super) fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let Some(space) = self.space_mut() else {
            return;
        };
        if space.root == root || !root.is_dir() {
            return;
        }
        space.root = root.clone();
        cx.emit(WorkspaceEvent::RootChanged(root));
        self.schedule_save(cx);
        cx.notify();
    }

    /// The Files sidebar's search field: the palette's file finder.
    pub fn search_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Category::Files, window, cx);
    }

    /// The sidebar header: pick a folder, [`Self::set_root`] to it and move
    /// the focused agent there too, so the files shown are the ones it works
    /// on. An agent with a conversation asks first (it restarts fresh).
    /// With a pane of another machine focused, that machine's explorer
    /// instead, to show another of its folders in the tab
    /// ([`Self::browse_focused_machine`]).
    pub fn choose_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(fingerprint) = self.focused_machine(cx) {
            self.browse_focused_machine(fingerprint, window, cx);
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
            let Some(path) = paths.pop() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.move_root(path, window, cx));
        })
        .detach();
    }

    /// [`Self::choose_root`]'s pick: the sidebar and the focused agent follow
    /// `root`, after a confirmation when the agent would lose a conversation.
    fn move_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused_pane();
        // A canvas's agent floats in it instead of being the pane's.
        let canvas = focused.and_then(|id| self.canvas_view(id).map(|view| (id, view)));
        let agent = focused
            .and_then(|id| self.panes.get(&id))
            .and_then(|pane| pane.session.clone())
            .or_else(|| {
                canvas
                    .as_ref()
                    .and_then(|(_, view)| view.read(cx).agent_session())
            })
            .filter(|session| *session.read(cx).cwd() != root);
        if !agent
            .as_ref()
            .is_some_and(|agent| agent.read(cx).has_conversation())
        {
            self.commit_root(root, agent, canvas, window, cx);
            return;
        }
        let folder = ui::split_path(&root).1;
        let title = format!(
            "{} \u{201c}{folder}\u{201d}?",
            language::text(cx, "workspace.move_agent.title.prefix")
        );
        let description = language::text(cx, "workspace.move_agent.why");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (this, agent, canvas, root) =
                (this.clone(), agent.clone(), canvas.clone(), root.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.move_agent.ok"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (agent, canvas, root) = (agent.clone(), canvas.clone(), root.clone());
                    let _ = this.update(cx, |this, cx| {
                        this.commit_root(root, agent, canvas, window, cx)
                    });
                    true
                })
        });
    }

    /// Move the sidebar, the focused `canvas` pane (where its agent starts)
    /// and `agent` to `root`.
    fn commit_root(
        &mut self,
        root: PathBuf,
        agent: Option<Entity<SessionView>>,
        canvas: Option<(PaneId, Entity<CanvasView>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, view)) = canvas {
            view.update(cx, |view, _| view.set_cwd(root.clone()));
            if let Some(pane) = self.panes.get_mut(&id) {
                pane.cwd = root.clone();
            }
            // Saved even when the sidebar already shows `root`.
            self.schedule_save(cx);
        }
        if let Some(agent) = agent {
            agent.update(cx, |agent, cx| agent.change_cwd(root.clone(), window, cx));
        }
        self.set_root(root, cx);
    }

    pub(super) fn rename_workspace(&mut self, index: usize, name: String, cx: &mut Context<Self>) {
        self.replace_workspace_name(index, &name);
        self.workspace_name_committed(index, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Rename the workspace with this id, if it is still open.
    pub(super) fn rename_workspace_by_id(
        &mut self,
        id: WorkspaceId,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.spaces.iter().position(|space| space.id == id) {
            self.rename_workspace(index, name, cx);
        }
    }

    /// Every committed rename reaches an open switcher from here — the
    /// switcher's own (which stays open), the CLI's (`gsd workspace
    /// rename`), the guarded one and the sidebar's rename field — so its
    /// row takes the committed name, keeping its place on the next refresh
    /// instead of dropping and appending the renamed workspace as new. The
    /// row is named by the workspace's id — its identity, which a deletion
    /// behind the switcher or a duplicate name never confuses — not by the
    /// index the rename was given, which a deletion may have compacted away
    /// from the rows' cached ones.
    ///
    /// It also ends a run of Next / Previous: a rename can take the
    /// workspace out of the search's matches, so the rows the run holds may
    /// no longer match what the sidebar draws. Neither freeze needs a call:
    /// their rows are keyed by the workspace's id, which a rename never
    /// changes, so the renamed row keeps its frozen place in its section.
    pub(super) fn workspace_name_committed(&mut self, index: usize, cx: &mut Context<Self>) {
        self.workspace_cycle = None;
        if let (Some(space), Some((Overlay::Palette(view), _))) =
            (self.spaces.get(index), &self.overlay)
        {
            let (id, name) = (space.id, space.name.clone());
            view.update(cx, |view, cx| view.workspace_renamed(id, name, cx));
        }
    }

    /// Only the live name: once the rename stands, the caller reports it
    /// with [`Self::workspace_name_committed`].
    pub(super) fn replace_workspace_name(&mut self, index: usize, name: &str) -> Option<String> {
        let others = self
            .spaces
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, s)| s.name.as_str());
        let name = workspaces::unique_name(others, name);
        self.spaces
            .get_mut(index)
            .map(|space| std::mem::replace(&mut space.name, name))
    }

    pub(super) fn confirm_delete_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get(index) else {
            return;
        };
        if self.spaces.len() < 2 {
            return;
        }
        let title = format!(
            "{} \u{201c}{}\u{201d}?",
            language::text(cx, "workspace.delete.title.prefix"),
            space.name
        );
        let tabs = space.tabs.len();
        let description = format!(
            "{} {tabs} {} {}",
            language::text(cx, "workspace.delete.tabs.prefix"),
            language::text(
                cx,
                if tabs == 1 {
                    "workspace.delete.tabs.one"
                } else {
                    "workspace.delete.tabs.other"
                }
            ),
            language::text(cx, "workspace.delete.tabs.suffix")
        );
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.menu.delete"))
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.delete_workspace(index, window, cx));
                    true
                })
        });
    }

    pub(super) fn delete_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces.len() || self.spaces.len() < 2 {
            return;
        }
        self.close_popups(window, cx);
        self.finish_workspace_rename(false, window, cx);
        let mut others = self.spaces.iter().enumerate();
        if others.all(|(i, space)| i == index || space.tabs.is_empty()) && self.home.is_none() {
            // Nothing is left to switch to.
            self.show_command_center(window, cx);
        }
        if index == self.current {
            let next = self.previous_workspace(index).unwrap_or(0);
            if self.home.is_some() {
                // Removing opens nothing: the Command center stays.
                self.current = next;
                cx.emit(WorkspaceEvent::RootChanged(self.spaces[next].root.clone()));
            } else {
                self.switch_workspace(next, window, cx);
            }
        }
        let space = self.spaces.remove(index);
        // The grouped sections freeze, keyed by the workspace's id: the
        // deleted workspace's id leaves it with its row — ids are never
        // reused, so a workspace that later reuses the name is a new id
        // that appends instead of taking the gone row's frozen place.
        // The id-keyed order freeze needs no call: a key that is gone is
        // skipped by the replay itself.
        self.grouped_view.removed(space.id);
        // The list changed: a keyboard cycle's captured order no longer
        // describes it.
        self.workspace_cycle = None;
        self.remember_folder(space.root.clone());
        self.forget_closed_in(index);
        self.tab_list.forget_group(space.id);
        for tab in space.tabs {
            for pane in tab.leaves() {
                // An agent a server runs is left running there, detached,
                // as "Leave running in background" leaves it; a tab not
                // built yet never attached. Dropping any other session
                // drops its PiProcess, which shuts the backend down.
                if let Some(agent) = self.pane_agent(pane, cx) {
                    agent.update(cx, |agent, _| agent.leave_running());
                }
                self.drop_pane(pane, cx);
            }
        }
        if self.current > index {
            self.current -= 1;
        }
        // Workspace-indexed state follows the shift, or goes with the workspace.
        self.tab_selection = self.tab_selection.take().and_then(|sel| {
            let moved =
                gentle_core::workspaces::adjust_workspace_index_after_delete(sel.space, index);
            super::tab_panel::remap_selection_space(Some(sel), moved)
        });
        // A workspace deleted behind an open switcher (the CLI's
        // `remove --force`, or its last tab exiting while Last tab close
        // is "Close the workspace") compacts the live indices while its
        // cached rows still hold the ones it opened with: refresh them,
        // so the deleted one's row drops, the survivors' rows take their
        // live indices back, and a rename or Enter behind the switcher
        // names the workspace it should — the merge keeps each surviving
        // row's place and the highlight follows the workspace it was on.
        self.refresh_open_switcher(cx);
        // The switch away from the workspace shown, when the deletion
        // removed it, moved the keyboard to the workspace it switched to;
        // an open switcher takes it back, as a creation does — its inline
        // rename when one runs, its search otherwise — so the keys keep
        // reaching the rows the refresh drew.
        if let Some((Overlay::Palette(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.refocus(window, cx));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// The workspace shown last before `index`: where deleting `index`
    /// switches to. `None` when it is the only one.
    pub(super) fn previous_workspace(&self, index: usize) -> Option<usize> {
        (0..self.spaces.len())
            .filter(|i| *i != index)
            .max_by_key(|i| self.spaces[*i].last_active)
    }

    /// Drag a workspace row in the vertical sidebar to reorder workspaces:
    /// put them in `order` (`order[new_index]` is the old index).
    /// The shown workspace is tracked by identity and every
    /// workspace-indexed state is remapped (dropped when it has no new
    /// index). Open menus and the badge picker close, since they hold
    /// workspace indexes. While the list is sorted, applying an order
    /// switches the setting back to Manual with it: a drop first settles
    /// the order the sidebar is showing as the new manual one
    /// ([`Self::settle_drawn_order_for_drop`]), so the arrangement this
    /// applies is the one on screen.
    pub(super) fn apply_workspace_order(
        &mut self,
        order: &[usize],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_popups(window, cx);
        // The list is about to move: a keyboard cycle's captured order no
        // longer describes it.
        self.workspace_cycle = None;
        let sorted = workspace_order::choice(cx) != WorkspaceOrder::Manual;
        let order: Vec<usize> = order.to_vec();
        let remap = gentle_core::workspaces::workspace_index_remap(&order);

        let mut old: Vec<Option<Space>> = self.spaces.drain(..).map(Some).collect();
        self.spaces = order
            .iter()
            .filter_map(|old_index| old.get_mut(*old_index).and_then(Option::take))
            .collect();

        self.current = remap.get(self.current).copied().unwrap_or(0);
        self.workspace_rename = self.workspace_rename.take().and_then(|mut rename| {
            rename.index = *remap.get(rename.index)?;
            Some(rename)
        });
        self.closed
            .retain_mut(|closed| match remap.get(closed.space) {
                Some(new) => {
                    closed.space = *new;
                    true
                }
                None => false,
            });
        let selection_space = self
            .tab_selection
            .as_ref()
            .and_then(|sel| remap.get(sel.space).copied());
        self.tab_selection =
            super::tab_panel::remap_selection_space(self.tab_selection.take(), selection_space);
        if sorted {
            workspace_order::set_choice(WorkspaceOrder::Manual, cx);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub(super) fn confirm_switch_branch(
        &mut self,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.root();
        let title = format!(
            "{} \u{201c}{branch}\u{201d}?",
            language::text(cx, "workspace.branch_switch.title.prefix")
        );
        let description = format!(
            "{} {branch} {} {}. {}",
            language::text(cx, "workspace.branch_switch.why.prefix"),
            language::text(cx, "workspace.branch_switch.why.in"),
            ui::split_path(&root).1,
            language::text(cx, "workspace.branch_switch.why.suffix")
        );
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (this, root, branch) = (this.clone(), root.clone(), branch.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.branch_switch.ok"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (root, branch) = (root.clone(), branch.clone());
                    let _ = this.update(cx, |_, cx| {
                        cx.spawn_in(window, async move |_, cx| {
                            let label = branch.clone();
                            let result = cx
                                .background_executor()
                                .spawn(async move {
                                    crate::features::palette::switch_branch(&root, &branch)
                                })
                                .await;
                            let _ = cx.update(|window, cx| {
                                let note = match result {
                                    Ok(()) => Notification::success(format!(
                                        "{} {label}",
                                        language::text(cx, "workspace.branch_switched.prefix")
                                    )),
                                    Err(message) => Notification::error(message),
                                };
                                window.push_notification(note, cx);
                            });
                        })
                        .detach();
                    });
                    true
                })
        });
    }

    // ── Panes ───────────────────────────────────────────────────────────────
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui_kit::{Entity, TestAppContext, WindowHandle};

    use super::super::render::tests::drawn_workspaces;
    use super::super::tab_panel::tests::with_workspace;
    use super::{
        ExplorerEvent, NewTab, NewTerminalTab, NextAgent, NextWorkspace, OpenWorkspaces, Overlay,
        PaneKind, PaneTree, PrevAgent, PrevWorkspace, SavedPane, SavedTab, Space, Tab, TabState,
        Workspace, WorkspaceEvent, workspaces,
    };

    /// A folder of its own under the system temp dir, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gentle-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(workspaces::root_key(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    /// The recent folders the switcher offers, checked right here.
    fn offered(ws: &Workspace) -> Vec<PathBuf> {
        let roots = ws.spaces.iter().map(|space| space.root.clone()).collect();
        workspaces::without_workspace(
            workspaces::existing_folders(ws.recent_folders.clone()),
            roots,
        )
    }

    fn explorer_open(ws: &Workspace) -> bool {
        matches!(ws.overlay, Some((Overlay::Explorer(_), _)))
    }

    /// The workspace the open switcher's highlight sits on, as its live
    /// index and the name its row shows.
    fn picked(ws: &Entity<Workspace>, cx: &gpui_kit::App) -> Option<(usize, String)> {
        let Some((Overlay::Palette(view), _)) = &ws.read(cx).overlay else {
            panic!("the switcher is not open");
        };
        view.read(cx).picked()
    }

    /// The create row the open switcher's search draws, as its detail text
    /// and the folder its Enter creates in.
    fn create_row(ws: &Entity<Workspace>, cx: &gpui_kit::App) -> Option<(String, PathBuf)> {
        let Some((Overlay::Palette(view), _)) = &ws.read(cx).overlay else {
            panic!("the switcher is not open");
        };
        view.read(cx).create_row()
    }

    /// No saved workspace and no folder: none is created, no folder is asked
    /// for over the Command center, and the empty list is what gets saved.
    #[gpui::test]
    fn a_launch_without_workspaces_asks_for_no_folder(cx: &mut TestAppContext) {
        with_workspace(cx, Vec::new(), 0, |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert!(ws.spaces.is_empty(), "no workspace is created");
            assert!(ws.home.is_some());
            assert!(ws.overlay.is_none(), "nothing opens over it");
            assert_eq!(ws.active_cwd(cx), crate::cli::default_cwd());
            assert_eq!(ws.root(), crate::cli::default_cwd());
            assert!(ws.tab().is_none());
            assert!(ws.panes.is_empty());
            assert!(ws.snapshot(cx).workspaces.is_empty(), "an empty list saves");
        });
    }

    /// A new tab in the empty state has no folder, so the explorer opens and
    /// nothing is created.
    #[gpui::test]
    fn without_a_workspace_a_new_tab_asks_for_a_folder(cx: &mut TestAppContext) {
        with_workspace(cx, Vec::new(), 0, |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert!(ws.spaces.is_empty());
            ws.on_new_tab(&NewTab, window, cx);
            assert!(explorer_open(ws), "⌘T opens the explorer");
            // Again while it shows: it stays open.
            ws.on_new_terminal_tab(&NewTerminalTab, window, cx);
            assert!(explorer_open(ws));
            assert!(ws.spaces.is_empty());
            assert!(ws.panes.is_empty());
        });
    }

    /// Choosing a folder in the explorer creates the first workspace there,
    /// with the tab asked for, and the Files sidebar is told its root.
    #[gpui::test]
    fn choosing_a_folder_creates_the_first_workspace(cx: &mut TestAppContext) {
        let folder = Folder::new("first-workspace");
        type Captured = (Entity<Workspace>, WindowHandle<gpui_kit::base::Root>);
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            ws.open_explorer(window, cx);
            let handle = window.window_handle().downcast().unwrap();
            *out.borrow_mut() = Some((cx.entity(), handle));
        });
        let (workspace, _) = captured.borrow_mut().take().unwrap();
        let roots: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
        let seen = roots.clone();
        cx.update(|cx| {
            cx.subscribe(&workspace, move |_, event: &WorkspaceEvent, _| {
                if let WorkspaceEvent::RootChanged(root) = event {
                    seen.borrow_mut().push(root.clone());
                }
            })
            .detach();
            let Some((Overlay::Explorer(view), _)) = &workspace.read(cx).overlay else {
                panic!("the explorer must be open");
            };
            let chosen = folder.0.clone();
            view.clone()
                .update(cx, |_, cx| cx.emit(ExplorerEvent::OpenTerminal(chosen)));
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.spaces[ws.current].root, folder.0);
            assert_eq!(ws.spaces[ws.current].tabs.len(), 1);
            assert!(ws.focused_pane().is_some());
            assert!(ws.overlay.is_none());
            assert_eq!(ws.snapshot(cx).workspaces.len(), 1);
        });
        assert_eq!(roots.borrow().as_slice(), std::slice::from_ref(&folder.0));
    }

    /// Open here (⌘↵) in the explorer opens Gentle Shell in that folder: a
    /// new workspace comes with an agent tab, shown; choosing the same folder
    /// again shows that agent instead of opening a second one.
    #[gpui::test]
    fn open_here_opens_an_agent_in_the_folder(cx: &mut TestAppContext) {
        let folder = Folder::new("open-here");
        // A folder that's gone, so the agent starts no backend.
        let chosen = folder.0.join("gone");
        type Captured = Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, Vec::new(), 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        for _ in 0..2 {
            cx.update(|cx| {
                let window = cx.windows()[0];
                window
                    .update(cx, |_, window, cx| {
                        workspace.update(cx, |ws, cx| ws.open_explorer(window, cx))
                    })
                    .unwrap();
                let Some((Overlay::Explorer(view), _)) = &workspace.read(cx).overlay else {
                    panic!("the explorer must be open");
                };
                let chosen = chosen.clone();
                view.clone()
                    .update(cx, |_, cx| cx.emit(ExplorerEvent::OpenAgent(chosen)));
            });
            cx.run_until_parked();
            cx.read(|cx| {
                let ws = workspace.read(cx);
                assert_eq!(ws.spaces.len(), 1);
                assert_eq!(ws.spaces[ws.current].tabs.len(), 1, "one agent, never two");
                let pane = ws.focused_pane().expect("the agent is shown");
                assert_eq!(ws.panes[&pane].item.kind, PaneKind::Agent);
                assert!(ws.overlay.is_none());
            });
        }
    }

    /// A tab opened with its own folder while no workspace is open (a file
    /// from the explorer, a resumed session, a setup terminal) makes that
    /// folder the first workspace.
    #[gpui::test]
    fn a_tab_opened_without_a_workspace_creates_one_at_its_folder(cx: &mut TestAppContext) {
        let folder = Folder::new("tab-folder");
        let root = folder.0.clone();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.current, 0);
            assert_eq!(ws.spaces[ws.current].root, root);
            assert_eq!(ws.spaces[ws.current].tabs.len(), 1);
            assert!(ws.focused_pane().is_some());
        });
    }

    /// With a saved workspace and no folder, the one shown last comes back
    /// and nothing opens over it.
    #[gpui::test]
    fn a_launch_restores_the_workspace_shown_last(cx: &mut TestAppContext) {
        let spaces = vec![
            Space::new("A".into(), std::env::temp_dir()),
            Space::new("B".into(), std::env::temp_dir()),
        ];
        with_workspace(cx, spaces, 1, |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.current, 1);
            assert!(ws.overlay.is_none());
        });
    }

    /// Showing a workspace and deleting one remember their folders, most
    /// recent first, and save them. A folder gone from disk stays remembered
    /// but isn't offered; the palette leaves out folders with a workspace.
    #[gpui::test]
    fn opened_and_closed_workspace_folders_are_remembered(cx: &mut TestAppContext) {
        let a = Folder::new("recent-a");
        let b = Folder::new("recent-b");
        let c = Folder::new("recent-c");
        let (a, b, c) = (a.0.clone(), b.0.clone(), c.0.clone());
        let spaces = vec![
            Space::new("A".into(), a.clone()),
            Space::new("B".into(), b.clone()),
            Space::new("C".into(), c.clone()),
        ];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            assert!(ws.snapshot(cx).recent_folders.is_empty());
            ws.switch_workspace(1, window, cx);
            ws.switch_workspace(2, window, cx);
            // Shown again: still once, first.
            ws.switch_workspace(1, window, cx);
            ws.switch_workspace(2, window, cx);
            ws.delete_workspace(0, window, cx);
            let remembered = vec![a.clone(), c.clone(), b.clone()];
            assert_eq!(ws.snapshot(cx).recent_folders, remembered);
            assert_eq!(offered(ws), std::slice::from_ref(&a));

            std::fs::remove_dir(&b).unwrap();
            assert_eq!(
                workspaces::existing_folders(ws.recent_folders.clone()),
                [a.clone(), c.clone()]
            );
            assert_eq!(ws.snapshot(cx).recent_folders, remembered);
        });
    }

    /// Issue #1816: a sleeping disk, a stopped WSL distro or a network share
    /// takes seconds to answer, so opening the switcher asks the disk nothing
    /// about the recent folders or the workspaces' roots. What changes right
    /// after it opens is therefore what it shows.
    #[gpui::test]
    fn the_switcher_opens_before_the_recent_folders_are_checked(cx: &mut TestAppContext) {
        let (kept, gone, open) = (
            Folder::new("late-kept"),
            Folder::new("late-gone"),
            Folder::new("late-open"),
        );
        // `open` reached another way, once `inner` exists.
        let inner = open.0.join("inner");
        let spaces = vec![Space::new("A".into(), inner.join(".."))];
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1200., 1.);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.recent_folders = vec![gone.0.clone(), kept.0.clone(), open.0.clone()];
                ws.on_open_workspaces(&OpenWorkspaces, window, cx);
            });
            std::fs::remove_dir(&gone.0).unwrap();
            std::fs::create_dir(&inner).unwrap();
        });
        cx.run_until_parked();
        let listed = ws.read_with(&cx, |ws, cx| {
            let Some((Overlay::Palette(view), _)) = &ws.overlay else {
                panic!("the switcher opens");
            };
            view.read(cx).listed_folders()
        });
        std::fs::remove_dir(&inner).unwrap();
        assert_eq!(listed, std::slice::from_ref(&kept.0));
    }

    /// The same for the folder explorer, which lists them on top.
    #[gpui::test]
    fn the_explorer_opens_before_the_recent_folders_are_checked(cx: &mut TestAppContext) {
        let (root, kept, gone) = (
            Folder::new("late-root"),
            Folder::new("late-shown"),
            Folder::new("late-missing"),
        );
        let spaces = vec![Space::new("A".into(), root.0.clone())];
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1200., 1.);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.recent_folders = vec![gone.0.clone(), kept.0.clone()];
                ws.open_explorer(window, cx);
            });
            std::fs::remove_dir(&gone.0).unwrap();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("explorer-recent-0").is_some());
        assert!(cx.debug_bounds("explorer-recent-1").is_none());
    }

    /// Issue #1075: a recent folder the user removes is gone from the list
    /// and from what is saved, until it is opened as a workspace again.
    #[gpui::test]
    fn a_removed_recent_folder_is_forgotten(cx: &mut TestAppContext) {
        let (fa, fb) = (Folder::new("forget-a"), Folder::new("forget-b"));
        let (a, b) = (fa.0.clone(), fb.0.clone());
        let spaces = vec![
            Space::new("A".into(), a.clone()),
            Space::new("B".into(), b.clone()),
        ];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            ws.switch_workspace(1, window, cx);
            ws.delete_workspace(0, window, cx);
            assert_eq!(offered(ws), std::slice::from_ref(&a));
            ws.forget_folder(&a, cx);
            assert!(offered(ws).is_empty());
            assert!(!ws.snapshot(cx).recent_folders.contains(&a));
        });
    }

    /// Removing a recent folder removes exactly the stored entry: one saved
    /// as a symlink to another remembered folder goes, and the folder it
    /// points to stays.
    #[cfg(unix)]
    #[gpui::test]
    fn a_removed_recent_folder_is_matched_as_stored(cx: &mut TestAppContext) {
        let ft = Folder::new("forget-target");
        let target = ft.0.clone();
        let link = std::env::temp_dir().join(format!(
            "gentle-forget-link-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_ne!(workspaces::root_key(link.clone()), link);
        let spaces = vec![Space::new("A".into(), target.clone())];
        let (stored_link, kept) = (link.clone(), target.clone());
        with_workspace(cx, spaces, 0, move |ws, _window, cx| {
            ws.recent_folders = vec![stored_link.clone(), kept.clone()];
            ws.forget_folder(&stored_link, cx);
            assert_eq!(ws.snapshot(cx).recent_folders, std::slice::from_ref(&kept));
        });
        std::fs::remove_file(&link).unwrap();
    }

    /// A launch remembers the folder it shows.
    #[gpui::test]
    fn a_launch_remembers_the_folder_it_shows(cx: &mut TestAppContext) {
        let folder = Folder::new("launch-recent");
        let root = folder.0.clone();
        let spaces = vec![Space::new("A".into(), root.clone())];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert_eq!(ws.snapshot(cx).recent_folders, std::slice::from_ref(&root));
        });
    }

    /// A folder argument still selects its workspace, creating it when new.
    #[gpui::test]
    fn a_launch_with_a_folder_shows_its_workspace(cx: &mut TestAppContext) {
        let folder = Folder::new("launch-folder");
        let root = folder.0.clone();
        let spaces = vec![Space::new("A".into(), std::env::temp_dir())];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            ws.show_launch(Some(root.clone()), None, window, cx);
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.current, 1);
            assert_eq!(ws.spaces[ws.current].root, root);
            assert!(ws.overlay.is_none());
        });
        drop(folder);
        // The same with none saved.
        let folder = Folder::new("launch-folder-alone");
        let root = folder.0.clone();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            ws.show_launch(Some(root.clone()), None, window, cx);
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.spaces[ws.current].root, root);
            assert!(ws.overlay.is_none());
        });
    }

    #[gpui::test]
    fn grouping_a_folder_targets_its_new_or_existing_workspace(cx: &mut TestAppContext) {
        let folder = Folder::new("group-folder");
        let root = folder.0.clone();
        with_workspace(cx, spaces(&["A"]), 0, move |ws, window, cx| {
            for group in ["P", "Q"] {
                ws.show_folder(root.clone(), window, cx);
                ws.assign_workspace_to_group(ws.current, group, cx);
                assert_eq!(ws.spaces.len(), 2);
                assert_eq!(ws.spaces[0].project_group, None);
                assert_eq!(ws.spaces[ws.current].root, root);
                assert_eq!(ws.spaces[ws.current].project_group.as_deref(), Some(group));
                ws.switch_workspace(0, window, cx);
            }
        });
    }

    fn spaces(names: &[&str]) -> Vec<Space> {
        names
            .iter()
            .map(|name| Space::new(name.to_string(), std::env::temp_dir()))
            .collect()
    }

    /// Next / previous workspace follow the sidebar's order and wrap at
    /// both ends; workspace N goes to the Nth (9: the last), and a number
    /// past the last one changes nothing.
    #[gpui::test]
    fn moving_between_workspaces_wraps_in_sidebar_order(cx: &mut TestAppContext) {
        with_workspace(cx, spaces(&["A", "B", "C"]), 0, |ws, window, cx| {
            let mut seen = Vec::new();
            for _ in 0..3 {
                ws.on_next_workspace(&NextWorkspace, window, cx);
                seen.push(ws.current);
            }
            assert_eq!(seen, [1, 2, 0]);
            seen.clear();
            for _ in 0..3 {
                ws.on_prev_workspace(&PrevWorkspace, window, cx);
                seen.push(ws.current);
            }
            assert_eq!(seen, [2, 1, 0]);
            ws.go_to_workspace(2, window, cx);
            assert_eq!(ws.current, 1);
            ws.go_to_workspace(9, window, cx);
            assert_eq!(ws.current, 2);
            ws.go_to_workspace(5, window, cx);
            assert_eq!(ws.current, 2, "there is no fifth workspace");
            assert_eq!(ws.spaces.len(), 3);
            assert!(ws.overlay.is_none());
        });
    }

    /// With one workspace, or none, moving between workspaces does nothing:
    /// no switch, no explorer, nothing created.
    #[gpui::test]
    fn moving_between_workspaces_needs_two(cx: &mut TestAppContext) {
        with_workspace(cx, spaces(&["A"]), 0, |ws, window, cx| {
            ws.on_next_workspace(&NextWorkspace, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            ws.go_to_workspace(9, window, cx);
            assert_eq!((ws.current, ws.spaces.len()), (0, 1));
            assert!(ws.overlay.is_none());
        });
        with_workspace(cx, Vec::new(), 0, |ws, window, cx| {
            ws.on_next_workspace(&NextWorkspace, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            ws.on_next_agent(&NextAgent, window, cx);
            ws.on_prev_agent(&PrevAgent, window, cx);
            for n in 1..=9 {
                ws.go_to_workspace(n, window, cx);
            }
            assert!(ws.spaces.is_empty());
            assert!(ws.overlay.is_none(), "no explorer opens");
            assert!(ws.panes.is_empty());
        });
    }

    /// The agent tabs of the shown workspace are the ones whose focused pane
    /// is an agent, as the sidebar marks them, built or not: terminals,
    /// files, canvases and a split whose focused pane is a terminal are not.
    /// With no agent besides the shown tab, next / previous agent stay.
    #[gpui::test]
    fn agent_tabs_are_the_ones_showing_an_agent(cx: &mut TestAppContext) {
        let pane = |kind| SavedPane {
            kind,
            cwd: std::env::temp_dir(),
            path: None,
            session: None,
            title: None,
            served: None,
            agent: None,
        };
        let tab = |id, layout: PaneTree<SavedPane>, focused| Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                stamps: Default::default(),
                layout,
                pinned: false,
                focused,
            }),
        };
        let split = || PaneTree::Split {
            axis: crate::shared::pane::SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneTree::Leaf(pane(PaneKind::Agent))),
            second: Box::new(PaneTree::Leaf(pane(PaneKind::Terminal))),
        };
        let mut space = Space::new("A".into(), std::env::temp_dir());
        space.tabs = vec![
            tab(1, PaneTree::Leaf(pane(PaneKind::Agent)), 0),
            tab(2, PaneTree::Leaf(pane(PaneKind::Terminal)), 0),
            tab(3, PaneTree::Leaf(pane(PaneKind::Canvas)), 0),
            tab(4, PaneTree::Leaf(pane(PaneKind::File)), 0),
            tab(5, split(), 1),
            tab(6, split(), 0),
        ];
        let mut other = Space::new("B".into(), std::env::temp_dir());
        other.tabs = vec![tab(7, PaneTree::Leaf(pane(PaneKind::Agent)), 0)];
        with_workspace(cx, vec![space, other], 0, |ws, window, cx| {
            assert_eq!(ws.agent_tabs(), [true, false, false, false, false, true]);
            // A built terminal tab is not one either.
            ws.open_tab(
                PaneKind::Terminal,
                std::env::temp_dir(),
                None,
                None,
                window,
                cx,
            );
            assert_eq!(
                ws.agent_tabs(),
                [true, false, false, false, false, true, false]
            );
            // Only the shown workspace counts: B's agent is not reached.
            ws.spaces[0].tabs.retain(|t| t.id != 1 && t.id != 6);
            ws.spaces[0].active = ws.spaces[0].tabs.len() - 1;
            assert_eq!(ws.agent_tabs(), [false; 5]);
            ws.on_next_agent(&NextAgent, window, cx);
            ws.on_prev_agent(&PrevAgent, window, cx);
            assert_eq!((ws.current, ws.spaces[0].active), (0, 4));
        });
    }

    /// The Workspace order setting orders what is drawn: the sidebar's
    /// rows, the switcher's rows, Next / Previous workspace and workspace
    /// N — never the saved list, so the active workspace stays wherever it
    /// lands and drag targets keep their meaning.
    #[gpui::test]
    fn workspaces_follow_the_drawn_order_not_the_saved_one(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        // Created B before A: Recently opened draws A first.
        let mut b = Space::new("B".into(), std::env::temp_dir());
        b.opened = 100;
        let mut a = Space::new("A".into(), std::env::temp_dir());
        a.opened = 200;
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        with_workspace(cx, vec![b, a], 0, |ws, window, cx| {
            assert_eq!(ws.drawn_workspace_order(cx), vec![1, 0]);
            // The sidebar and the switcher's rows list A first.
            let spaces: Vec<usize> = ws.sidebar_spaces(cx).iter().map(|s| s.index).collect();
            assert_eq!(spaces, [1, 0]);
            let rows: Vec<usize> = ws.workspace_rows(cx).iter().map(|r| r.index).collect();
            assert_eq!(rows, [1, 0]);
            // The shown workspace (B) stays highlighted wherever it lands.
            assert!(ws.sidebar_spaces(cx)[1].current);
            // Next / previous wrap through the drawn order.
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 1, "B's next is A, drawn first");
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 0, "and back to B");
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            assert_eq!(ws.current, 1, "B's previous is A");
            // Workspace N is the Nth drawn; 9 the last one.
            ws.go_to_workspace(1, window, cx);
            assert_eq!(ws.current, 1);
            ws.go_to_workspace(2, window, cx);
            assert_eq!(ws.current, 0);
            ws.go_to_workspace(9, window, cx);
            assert_eq!(ws.current, 0, "the last drawn one");
            ws.go_to_workspace(5, window, cx);
            assert_eq!(ws.current, 0, "there is no fifth workspace");
            // The saved list never moved.
            let names: Vec<&str> = ws.spaces.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(names, ["B", "A"]);
        });
    }

    /// While the list is grouped, Next / Previous workspace and
    /// workspace N follow the drawn sections and skip the folded ones;
    /// with Group by: None the drawn order holds exactly as before,
    /// folded list or not.
    #[gpui::test]
    fn grouped_stepping_follows_the_sections_and_skips_folded_ones(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use crate::features::workspace::workspace_group;
        // The saved order (idle, needs, working) is not the sections'
        // order: Needs you, then Working — Idle folded away.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        with_workspace(
            cx,
            spaces(&["idle", "needs", "working"]),
            2,
            |ws, window, cx| {
                // The grouped walk belongs to the expanded sidebar, so
                // the fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                // A waiting pane in "needs", a running one in "working".
                for (at, needs_you, running) in [(1, true, false), (2, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(2, window, cx);
                // Next and previous wrap through the sections, skipping the
                // folded idle workspace.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 1, "the folded idle workspace is skipped");
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 2, "wraps to the working one");
                ws.on_prev_workspace(&PrevWorkspace, window, cx);
                assert_eq!(ws.current, 1);
                // Workspace N counts the sections' rows: the first is the
                // needs-you one, 9 the last.
                ws.go_to_workspace(1, window, cx);
                assert_eq!(ws.current, 1);
                ws.go_to_workspace(2, window, cx);
                assert_eq!(ws.current, 2);
                ws.go_to_workspace(9, window, cx);
                assert_eq!(ws.current, 2, "the last row, the working one");
                ws.go_to_workspace(3, window, cx);
                assert_eq!(ws.current, 2, "there is no third row");
                // Group by: None: the drawn order holds, as before, whatever
                // the folded list says.
                cx.set_global(workspace_group::Choice(WorkspaceGroupBy::None));
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 0, "the idle workspace is back in the walk");
                ws.go_to_workspace(1, window, cx);
                assert_eq!(ws.current, 0);
                ws.go_to_workspace(3, window, cx);
                assert_eq!(ws.current, 2, "the third workspace is back too");
            },
        );
    }

    /// Group by: Status replaces the project groups' layout: with groups
    /// saved, the keyboard walk and the switcher follow the status
    /// sections' drawn order, none of the project clustering in it; Group
    /// by: None brings the project groups' layout back, their membership
    /// intact.
    #[gpui::test]
    fn grouped_sections_replace_the_project_groups_in_the_walk(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::WorkspaceGroupBy;

        use crate::features::workspace::workspace_group;
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        with_workspace(
            cx,
            spaces(&["working", "needs", "idle"]),
            0,
            |ws, window, cx| {
                // The saved list holds a project group, G, with the working
                // and the idle workspace in it, apart.
                ws.spaces[0].project_group = Some("G".into());
                ws.spaces[2].project_group = Some("G".into());
                // The grouped walk belongs to the expanded sidebar, so
                // the fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                // A waiting pane in "needs", a running one in "working".
                for (at, needs_you, running) in [(1, true, false), (0, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(2, window, cx);
                // The sections draw Needs you (needs), Working (working),
                // Idle (idle): the walk and the switcher follow them, not
                // the project group's clustering of working with idle.
                assert_eq!(ws.keyboard_workspace_order(window, cx), vec![1, 0, 2]);
                let rows: Vec<usize> = ws.workspace_rows(cx).iter().map(|r| r.index).collect();
                assert_eq!(rows, vec![1, 0, 2], "the switcher follows the sections");
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 1, "idle's next wraps to the needs-you one");
                ws.go_to_workspace(1, window, cx);
                assert_eq!(ws.current, 1, "the first row is the needs-you one");
                ws.go_to_workspace(2, window, cx);
                assert_eq!(ws.current, 0, "the second row is the working one");
                // Group by: None brings the project groups back: G's
                // members cluster at the first member's place, the walk,
                // the switcher and the steps follow it, and the membership
                // the sections never touched is intact.
                cx.set_global(workspace_group::Choice(WorkspaceGroupBy::None));
                assert_eq!(ws.drawn_sidebar_order(cx), vec![0, 2, 1]);
                assert_eq!(ws.spaces[0].project_group.as_deref(), Some("G"));
                assert_eq!(ws.spaces[2].project_group.as_deref(), Some("G"));
                assert_eq!(ws.spaces[1].project_group, None);
                let rows: Vec<usize> = ws.workspace_rows(cx).iter().map(|r| r.index).collect();
                assert_eq!(rows, vec![0, 2, 1], "the switcher follows the groups");
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 2,
                    "working's next is the idle one, its group neighbour"
                );
                ws.go_to_workspace(2, window, cx);
                assert_eq!(ws.current, 2, "the second drawn one is the idle one");
            },
        );
    }

    /// With every section folded while grouped, the expanded
    /// navigator's walk holds nothing, so next / previous workspace and
    /// workspace N fall back to the flat drawn order — the rows are all
    /// on screen, only folded away — instead of doing nothing with no
    /// section left to walk.
    #[gpui::test]
    fn with_every_section_folded_the_keyboard_walks_the_flat_order(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use crate::features::workspace::workspace_group;
        // The saved order (idle, needs, working) is the flat drawn order
        // under Manual; every section is folded.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(GroupStatus::ALL.to_vec()));
        });
        with_workspace(
            cx,
            spaces(&["idle", "needs", "working"]),
            0,
            |ws, window, cx| {
                // A waiting pane in "needs", a running one in "working".
                for (at, needs_you, running) in [(1, true, false), (2, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                // The grouped walk belongs to the expanded sidebar, so
                // the fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.switch_workspace(0, window, cx);
                // The expanded navigator's grouped walk is the one that
                // falls back when every section is folded: it holds
                // nothing, and the keyboard walks the flat order.
                assert_eq!(ws.grouped_keyboard_spaces(window, cx), Some(vec![]));
                // Every section folded: the keyboard walks the flat drawn
                // order instead of stopping.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 1, "the flat drawn order is walked");
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 2, "it wraps through every row");
                ws.on_prev_workspace(&PrevWorkspace, window, cx);
                assert_eq!(ws.current, 1);
                // Workspace N counts the flat drawn order's rows.
                ws.go_to_workspace(1, window, cx);
                assert_eq!(ws.current, 0);
                ws.go_to_workspace(2, window, cx);
                assert_eq!(ws.current, 1);
                ws.go_to_workspace(9, window, cx);
                assert_eq!(ws.current, 2, "the last drawn one");
            },
        );
    }

    /// Next / Previous still leaves a workspace whose section is
    /// folded — its rows are not on screen, so the walk doesn't hold
    /// it: the step goes to the drawn workspace nearest in the
    /// direction asked, wrapping around, and the run it starts walks
    /// on from there.
    #[gpui::test]
    fn next_and_previous_leave_a_workspace_in_a_folded_section(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use crate::features::workspace::workspace_group;
        // A (idle) current, its section folded; B working, drawn.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        with_workspace(cx, spaces(&["idle", "working"]), 0, |ws, window, cx| {
            // The grouped walk belongs to the expanded sidebar, so the
            // fixture draws vertical tabs.
            ws.set_tab_layout(TabLayout::Vertical, cx);
            ws.switch_workspace(1, window, cx);
            ws.open_tab(
                PaneKind::Terminal,
                std::env::temp_dir(),
                None,
                None,
                window,
                cx,
            );
            let panes: Vec<_> = ws.spaces[1].tabs.iter().flat_map(Tab::leaves).collect();
            ws.panes.get_mut(&panes[0]).unwrap().running = true;
            ws.switch_workspace(0, window, cx);
            // Next and previous both reach the only drawn workspace.
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 1, "Next leaves the folded section");
            ws.switch_workspace(0, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            assert_eq!(ws.current, 1, "and so does Previous");
            // With more drawn sections the step takes the nearest one in
            // the direction asked: needs (2) comes before working (1),
            // so previous from the folded idle workspace (0) wraps to
            // the working one, next reaches the needs-you one first.
            ws.push_space(Some("needs".into()), std::env::temp_dir(), cx);
            ws.switch_workspace(2, window, cx);
            ws.open_tab(
                PaneKind::Terminal,
                std::env::temp_dir(),
                None,
                None,
                window,
                cx,
            );
            let panes: Vec<_> = ws.spaces[2].tabs.iter().flat_map(Tab::leaves).collect();
            ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
            ws.switch_workspace(0, window, cx);
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(
                ws.current, 2,
                "next goes to the first drawn workspace after Idle: needs"
            );
            ws.switch_workspace(0, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            assert_eq!(
                ws.current, 1,
                "previous wraps to the last drawn workspace before Idle: working"
            );
        });
    }

    /// A workspace the search hides still ranks where the flattened
    /// sections draw it: a step from it takes the drawn workspace
    /// nearest in the direction asked, not the walk's first or last —
    /// the hidden rows locate the current one, they never receive the
    /// step.
    #[gpui::test]
    fn next_and_previous_from_a_search_hidden_workspace_take_the_nearest_row(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::WorkspaceGroupBy;

        use crate::features::workspace::workspace_group;
        // Manual order aa, zz, ab, all idle; the search "a" hides zz,
        // the current workspace, leaving aa and ab on the walk.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        with_workspace(cx, spaces(&["aa", "zz", "ab"]), 1, |ws, window, cx| {
            // The grouped walk belongs to the expanded sidebar, so the
            // fixture draws vertical tabs.
            ws.set_tab_layout(TabLayout::Vertical, cx);
            ws.tab_search
                .update(cx, |input, cx| input.set_value("a", window, cx));
            // zz draws between aa and ab in the flattened Idle section,
            // so Next reaches ab — the row after it — and Previous aa.
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 2, "next reaches ab, the row after zz");
            ws.switch_workspace(1, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            assert_eq!(ws.current, 0, "previous reaches aa, the row before zz");
        });
    }

    /// Entering the sidebar changes no Next / Previous destination
    /// while the query, the statuses and the visible rows stay what
    /// they were: the search hides the current workspace, the pointer
    /// enters and freezes the sections — seeding the hidden row by
    /// its live status, at the place it last painted in — and the
    /// steps from it still take the rows they took before the entry.
    #[gpui::test]
    fn entering_the_sidebar_keeps_a_search_hidden_workspaces_steps(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::WorkspaceGroupBy;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // Manual order aa, zz, ab, all idle; the search "a" hides zz,
        // the current workspace, leaving aa and ab on the walk.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["aa", "zz", "ab"]), 1, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("a", window, cx));
            })
        });
        draw(&mut cx);
        // Before the entry: zz draws between aa and ab in the
        // flattened Idle section, so Next reaches ab and Previous aa.
        let step = |forward: bool, cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    if forward {
                        ws.on_next_workspace(&NextWorkspace, window, cx);
                    } else {
                        ws.on_prev_workspace(&PrevWorkspace, window, cx);
                    }
                })
            });
        };
        let back_to_hidden = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.switch_workspace(1, window, cx)));
        };
        step(true, &mut cx);
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 2, "next reaches ab, the row after zz")
        });
        back_to_hidden(&mut cx);
        step(false, &mut cx);
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 0, "previous reaches aa, the row before zz")
        });
        back_to_hidden(&mut cx);
        // The pointer enters the sidebar, the statuses unchanged: the
        // freeze seeds every row at the place it painted in, the
        // hidden current one included, so the steps from zz take the
        // same rows they took before the entry.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| ws.workspace_order_hover(true, cx));
        });
        step(true, &mut cx);
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "entering keeps next at ab, the row after the hidden zz"
            )
        });
        back_to_hidden(&mut cx);
        step(false, &mut cx);
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 0,
                "entering keeps previous at aa, the row before the hidden zz"
            )
        });
    }

    /// A step from a folded workspace ranks it by the section the
    /// held freeze shows, not by its agents' live state: a workspace
    /// frozen in folded Idle whose agent starts waiting wraps to the
    /// first drawn section, instead of jumping as though it sat in
    /// Needs you.
    #[gpui::test]
    fn a_step_from_a_folded_workspace_ranks_the_frozen_section_it_shows(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use crate::features::workspace::workspace_group;
        // A needs you, B working, C (current) idle; the Idle section folded.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        with_workspace(
            cx,
            spaces(&["needs", "working", "idle"]),
            0,
            |ws, window, cx| {
                // The grouped walk belongs to the expanded sidebar, so the
                // fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                for at in 0..3 {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    if at == 0 {
                        pane.needs_you = true;
                    } else if at == 1 {
                        pane.running = true;
                    }
                }
                ws.switch_workspace(2, window, cx);
                // The pointer over the sidebar freezes the sections as
                // drawn: C sits in Idle, the folded section.
                ws.workspace_order_hover(true, cx);
                // C's agent starts waiting behind the freeze: its live
                // status becomes Needs you, but its row stays in Idle.
                let panes: Vec<_> = ws.spaces[2].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
                assert_eq!(
                    ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx)
                        .iter()
                        .map(|section| (section.status, section.spaces.clone()))
                        .collect::<Vec<_>>(),
                    vec![
                        (GroupStatus::NeedsYou, vec![0]),
                        (GroupStatus::Working, vec![1]),
                        (GroupStatus::Idle, vec![2]),
                    ],
                    "the freeze keeps C's row in Idle though its agent waits"
                );
                // Next wraps to the first drawn section: A, not B, which
                // only a Needs-you rank of C would reach.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 0,
                    "next wraps to the first drawn section: needs, not working"
                );
            },
        );
    }

    /// A run of Next / Previous walks the grouped keyboard order —
    /// the drawn sections', skipping the folded ones — captured when
    /// the run began: a visit updates the stamps the sorted orders
    /// read, so each step would otherwise re-sort the list it is
    /// walking (under Last activity, Next, Next would bounce between
    /// two workspaces and never reach the third).
    #[gpui::test]
    fn a_keyboard_cycle_walks_the_grouped_sections(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_group;
        use crate::features::workspace::workspace_order;
        // Three workspaces that need you (A 30, B 20, C 10) and an idle
        // one, folded away; under Last activity the Needs you section
        // draws them A, B, C.
        cx.update(|cx| {
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        with_workspace(cx, spaces(&["A", "B", "C", "idle"]), 0, |ws, window, cx| {
            // The grouped walk belongs to the expanded sidebar, so the
            // fixture draws vertical tabs.
            ws.set_tab_layout(TabLayout::Vertical, cx);
            for at in 0..3 {
                ws.switch_workspace(at, window, cx);
                ws.open_tab(
                    PaneKind::Terminal,
                    std::env::temp_dir(),
                    None,
                    None,
                    window,
                    cx,
                );
                let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
            }
            ws.spaces[0].last_active = 30;
            ws.spaces[1].last_active = 20;
            ws.spaces[2].last_active = 10;
            ws.switch_workspace(0, window, cx);
            // A round of Next visits every drawn workspace once;
            // the folded idle one is never reached.
            let mut seen = Vec::new();
            for _ in 0..3 {
                ws.on_next_workspace(&NextWorkspace, window, cx);
                seen.push(ws.current);
            }
            assert_eq!(seen, [1, 2, 0], "a round walks the section it began in");
        });
    }

    /// The run's capture holds the drawn section each of its rows
    /// sat in, beside the rows themselves: an unchanged row set does
    /// not promise an unchanged grouped order — a row's agents
    /// changing state mid-run moves it between sections, and with it
    /// the order the sections draw — so the walk is rebuilt the step
    /// its rows' sections change. A visit's stamps, which only
    /// re-sort a section's rows, never rebuild it: the captured
    /// order keeps holding under Last activity
    /// (a_keyboard_cycle_walks_the_grouped_sections).
    #[gpui::test]
    fn a_workspace_moving_between_sections_mid_run_rebuilds_the_walk(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::WorkspaceGroupBy;

        use crate::features::workspace::workspace_group;
        // Manual order moving, needs, idle: "needs" waits, the walk
        // needs, moving, idle — one Needs-you row above two Idle
        // ones, no stamps sorting anything.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        with_workspace(
            cx,
            spaces(&["moving", "needs", "idle"]),
            0,
            |ws, window, cx| {
                // The grouped walk belongs to the expanded sidebar, so
                // the fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                for at in 0..2 {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    if at == 1 {
                        ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
                    }
                }
                // The run begins at "moving": Next reaches "idle",
                // the row after it in the walk it captured — needs,
                // moving, idle.
                ws.switch_workspace(0, window, cx);
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 2);
                // "moving"'s agent starts waiting mid-run: its row
                // moves to Needs you, above "idle", so the grouped
                // order changed though its rows did not — the walk is
                // rebuilt, and Next wraps to "moving", the first row
                // of the new order, not the captured wrap to
                // "needs".
                let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 0,
                    "a row moving between sections rebuilds the walk mid-run"
                );
            },
        );
    }

    /// Switching between the expanded panel and the compact rail mid-run
    /// ends the run too, as a fold does: the two presentations walk
    /// different orders — the sections' own, skipping the folded ones,
    /// and the flat drawn one — so a step would otherwise keep walking
    /// the order the switch took off the screen.
    #[gpui::test]
    fn compacting_the_rail_mid_run_ends_the_keyboard_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // "needs" waits, "works" runs and "idle" rests: with Idle
        // folded, the sections walk needs then works, while the rail
        // walks every row in the flat drawn order.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The run begins in the expanded panel: Next walks the drawn
        // sections — needs, works — and reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The rail takes the panel's place mid-run: the run ends, so the
        // next step walks the rail's flat order and reaches "idle", not
        // the wrap to "needs" the captured run would take.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_sidebar_compact(true, cx)));
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 2, "the rail's order is walked, not the run's")
        });
        // Expanding back ends the run as well: the sections walk again,
        // and "idle", its section folded, steps to the drawn row
        // nearest forward — "needs".
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_sidebar_compact(false, cx)));
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 0, "expanding ends the run too")
        });
    }

    /// The window crossing the width that compacts the navigator ends a
    /// run too, without any toggle: the responsive layout swaps the
    /// expanded panel for the rail on its own (`sidebar_compact` keeps
    /// its saved value), and the two presentations walk different
    /// orders — the sections' own, skipping the folded ones, and the
    /// flat drawn one — so a step would otherwise keep walking the
    /// order the width took off the screen, as a compact toggle's
    /// captured run would.
    #[gpui::test]
    fn the_window_compacting_the_rail_mid_run_ends_the_keyboard_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gpui_kit::{px, size};
        // As the compact-toggle test: "needs" waits, "works" runs and
        // "idle" rests, with Idle folded — the sections walk needs then
        // works, while the rail walks every row in the flat drawn order.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The run begins in the expanded panel: Next walks the drawn
        // sections — needs, works — and reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The window narrows past the width that compacts the
        // navigator: no toggle ran — the saved compact state keeps its
        // value — and the responsive layout alone draws the rail.
        cx.update(|window, cx| {
            window.resize(size(px(600.), px(600.)));
            window.bounds_changed(cx);
        });
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(!ws.sidebar_compact, "no toggle ran");
            assert!(
                ws.tab_list.rail_shown.get(),
                "the width alone draws the rail"
            );
        });
        // The run ends with the width: the next step walks the rail's
        // flat order and reaches "idle", not the wrap to "needs" the
        // captured run would take.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 2, "the rail's order is walked, not the run's")
        });
    }

    /// The width ends the run at the step, not only at the paint of
    /// the rail it swaps in: the resize alone changes the
    /// presentation the next frame would draw, and a step can arrive
    /// before that frame — the run began under the expanded panel,
    /// and the step must walk the rail the width draws, not the
    /// sections it took off the screen.
    #[gpui::test]
    fn the_width_compacting_the_rail_ends_the_run_before_its_paint(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gpui_kit::{px, size};
        // As the compact-toggle test: "needs" waits, "works" runs and
        // "idle" rests, with Idle folded — the sections walk needs
        // then works, while the rail walks every row in the flat
        // drawn order.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The run begins in the expanded panel: Next reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The window narrows and the step arrives in the same update,
        // before the frame that would paint the rail: the run ends at
        // the step, from the live presentation — the harness paints
        // the window only at an update's end, so the last paint still
        // records the expanded panel. The rail's flat order reaches
        // "idle"; the captured sections' walk would wrap to "needs".
        cx.update(|window, cx| {
            window.resize(size(px(600.), px(600.)));
            window.bounds_changed(cx);
            ws.update(cx, |ws, cx| {
                assert!(
                    !ws.tab_list.rail_shown.get(),
                    "no repaint drew the rail yet"
                );
                ws.on_next_workspace(&NextWorkspace, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "the rail the width draws is walked, not the sections'"
            )
        });
    }

    /// A layout preset that swaps the expanded panel for the rail ends
    /// a run too: apply_presentation flips the compact state itself,
    /// without the compact toggle, so the run ends there — before the
    /// preset's first repaint, not at it.
    #[gpui::test]
    fn a_layout_preset_compacting_the_rail_mid_run_ends_the_keyboard_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // As the compact-toggle test: "needs" waits, "works" runs and
        // "idle" rests, with Idle folded.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The run begins in the expanded panel: Next reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The preset applies the rail: sidebar_compact flips without
        // set_sidebar_compact, and the run ends before the repaint.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let mut profiles = ws.presentation_snapshot(cx);
                profiles.current_mut().workspace_visible = false;
                ws.apply_presentation(profiles, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert!(ws.sidebar_compact, "the preset flipped the compact state");
            assert!(
                ws.workspace_cycle.is_none(),
                "the preset ends the run before its repaint"
            );
        });
        draw(&mut cx);
        // The next step walks the rail's flat order and reaches "idle",
        // not the wrap to "needs" the captured run would take.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 2, "the rail's order is walked, not the run's")
        });
    }

    /// The first paint of the rail ends no keyboard run: a run can be
    /// born under the rail the width draws, before any frame painted
    /// it — the steps read the live presentation
    /// ([`Workspace::navigator_presentation`]), not the one the last
    /// paint recorded — so the run already walks the rail's order when
    /// the rail first paints, and that paint must not clear it: the
    /// next step keeps the order the run captured, not the re-sorted
    /// one the visit's stamp gives.
    #[gpui::test]
    fn the_first_rail_paint_keeps_a_run_born_under_the_rail(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        use gpui_kit::{px, size};

        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        // Under Last activity the fresh order is "b", "c", "a".
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("a", 10), space("b", 30), space("c", 20)],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // The window narrows past the width that compacts the
        // navigator, and the run begins in the same update, before any
        // frame paints the rail the width draws — the way two queued
        // key events with a slow frame between them would.
        cx.update(|window, cx| {
            window.resize(size(px(600.), px(600.)));
            window.bounds_changed(cx);
            ws.update(cx, |ws, cx| {
                assert!(
                    !ws.tab_list.rail_shown.get(),
                    "no repaint drew the rail yet"
                );
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 2));
        // The rail paints for the first time — `rail_shown` flips to
        // it, which the scroll anchoring reads — and the run keeps the
        // order it already walks: the next step continues to "a", not
        // the re-sorted fresh order back to "b".
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(ws.tab_list.rail_shown.get(), "the rail painted")
        });
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 0,
                "the first rail paint keeps the run it was born under"
            )
        });
    }

    /// A width round trip between two steps — the rail the narrow
    /// window paints, then the expanded panel the wide one paints
    /// again — ends a run that began under the expanded panel: the
    /// rail's paint took the captured order off the screen, and the
    /// panel coming back does not restore it, so the next step walks
    /// the live order, not the one the run captured before the rail
    /// ever painted.
    #[gpui::test]
    fn a_width_round_trip_through_the_rail_ends_the_run_between_steps(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        use gpui_kit::{px, size};

        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        // Under Last activity the fresh order is "b", "c", "a".
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("a", 10), space("b", 30), space("c", 20)],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // The run begins under the expanded panel: Next reaches "c",
        // and the visit stamps it — the live order is "c", "b", "a".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 2));
        // The window narrows past the width that compacts the
        // navigator and widens back, with no keyboard step between:
        // the rail paints, then the expanded panel paints again.
        cx.update(|window, cx| {
            window.resize(size(px(600.), px(600.)));
            window.bounds_changed(cx);
        });
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(ws.tab_list.rail_shown.get(), "the rail painted")
        });
        cx.update(|window, cx| {
            window.resize(size(px(1000.), px(600.)));
            window.bounds_changed(cx);
        });
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(
                !ws.tab_list.rail_shown.get(),
                "the expanded panel painted again"
            )
        });
        // The next step walks the live order — "c", "b", "a" — and
        // reaches "b", not the wrap to "a" the captured run holds
        // from before the rail ever painted.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 1,
                "the round trip through the rail ends the run the expanded panel began"
            )
        });
    }

    /// A round trip through no panel at all — the window narrowed past
    /// the width that leaves the panel no room, then widened back, with
    /// no step between — ends a run that began under a panel: the
    /// panel-less frame flips no `rail_shown`, so the expanded panel
    /// painting again is no flip either, and only the frame that took
    /// the panel away can end the run — otherwise it would keep walking
    /// an order no frame painted in between. A run that began under no
    /// panel keeps going: the shortcuts work without a navigator.
    #[gpui::test]
    fn a_width_round_trip_through_no_panel_ends_the_run_between_steps(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use super::super::tab_panel::NavigatorPresentation;
        use crate::features::workspace::workspace_order;
        use gpui_kit::{px, size};

        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        // Under Last activity the fresh order is "b", "c", "a".
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("a", 10), space("b", 30), space("c", 20)],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // The run begins under the expanded panel: Next reaches "c",
        // and the visit stamps it — the live order is "c", "b", "a".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 2));
        // The window narrows past the width that leaves the panel no
        // room at all: the panel-less frame paints, and it ends the
        // run — the expanded panel that paints on the way back flips
        // no `rail_shown`, so this is the only frame that can.
        cx.update(|window, cx| {
            window.resize(size(px(16.), px(600.)));
            window.bounds_changed(cx);
            ws.update(cx, |ws, cx| {
                assert_eq!(
                    ws.navigator_presentation(window, cx),
                    NavigatorPresentation::None,
                    "the narrow window draws no panel at all"
                );
            })
        });
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(
                ws.workspace_cycle.is_none(),
                "the panel-less frame ends the run the panel began"
            )
        });
        // The window widens back: the expanded panel paints again —
        // `rail_shown` never flipped, so the paint alone would keep
        // the gone run unnoticed.
        cx.update(|window, cx| {
            window.resize(size(px(1000.), px(600.)));
            window.bounds_changed(cx);
        });
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(
                !ws.tab_list.rail_shown.get(),
                "the expanded panel painted again"
            )
        });
        // The next step walks the live order — "c", "b", "a" — and
        // reaches "b", not the wrap to "a" the captured run would
        // hold from before the panel ever went away.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 1,
                "the round trip through no panel ends the run between steps"
            )
        });
    }

    /// A run born under the rail the width draws, before any frame
    /// painted it, ends at the expanded panel's paint when the window
    /// widens back before the rail ever painted: that paint is of a
    /// presentation the run did not begin under, and only a paint that
    /// matches the run's own presentation keeps it — the flip alone
    /// would never report this one, `rail_shown` having never turned.
    /// Narrowing again does not bring the run back: the next step walks
    /// the live order, not the one the gone run captured.
    #[gpui::test]
    fn an_expanded_paint_ends_a_run_born_under_the_unpainted_rail(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        use gpui_kit::{px, size};

        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        // Under Last activity the fresh order is "b", "c", "a".
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("a", 10), space("b", 30), space("c", 20)],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // The window narrows past the width that compacts the
        // navigator, the run begins in the same update — born under
        // the rail, before any frame painted it — and the window
        // widens back before the update ends: the way two queued
        // resizes and a key event with a slow frame between them
        // would land. Next reaches "c", stamping it — the live order
        // is "c", "b", "a".
        cx.update(|window, cx| {
            window.resize(size(px(600.), px(600.)));
            window.bounds_changed(cx);
            ws.update(cx, |ws, cx| {
                assert!(
                    !ws.tab_list.rail_shown.get(),
                    "no repaint drew the rail yet"
                );
                ws.on_next_workspace(&NextWorkspace, window, cx)
            });
            window.resize(size(px(1000.), px(600.)));
            window.bounds_changed(cx);
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 2));
        // The frame the update's end paints is the expanded panel's —
        // a presentation the run did not begin under, though
        // `rail_shown` never flipped: the rail never painted, so the
        // flip alone would never report this paint.
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(
                !ws.tab_list.rail_shown.get(),
                "no rail frame ever painted — the expanded panel did"
            );
            assert!(
                ws.workspace_cycle.is_none(),
                "the expanded paint ends the run born under the rail"
            )
        });
        // Narrowing again brings the rail's presentation back, so the
        // step's own live-presentation check alone would keep the
        // gone run — but the next step walks the live order —
        // "c", "b", "a" — and reaches "b", not the captured wrap
        // to "a".
        cx.update(|window, cx| {
            window.resize(size(px(600.), px(600.)));
            window.bounds_changed(cx);
        });
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 1,
                "the expanded paint ended the run the unpainted rail began"
            )
        });
    }

    /// The run's walk holds the rows the query leaves only while they
    /// stay the same rows: an unchanged query does not promise
    /// unchanged matches — a tab or a session arriving behind the run,
    /// a title changing — so the step rebuilds the walk when its rows
    /// change. A row the search newly matches is stepped onto the
    /// moment it appears, and a row the run's own visit hides again —
    /// its tab builds as one the query leaves no match for — is left,
    /// the step going to the nearest drawn workspace, never walking a
    /// row the sidebar no longer draws.
    #[gpui::test]
    fn a_row_the_search_newly_matches_rebuilds_the_walk_mid_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::{workspace_group, workspace_order};

        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        // "match-a" and "match-b" match the query; "other" has no
        // tab and a name that does not, so the search hides it — while
        // its stamp would draw it first under Last activity. The
        // matched rows' drawn order is "match-b", "match-a".
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![
                space("match-a", 10),
                space("match-b", 30),
                space("other", 50),
            ],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("match", window, cx));
            })
        });
        draw(&mut cx);
        // Next starts the run: it walks the matched rows — "match-b",
        // "match-a" — and reaches "match-a".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 0));
        // A tab whose title matches the query arrives in "other", the
        // way a restored session does: the search now draws its row,
        // and the unchanged query must not keep the run walking the
        // rows it captured — the walk is rebuilt, and the step
        // reaches "other", the row the fresh order puts next, not
        // the wrapped "match-b" the captured walk holds.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.spaces[2].tabs.push(Tab {
                    id: 50,
                    pinned: false,
                    state: TabState::Unbuilt(SavedTab {
                        stamps: Default::default(),
                        layout: PaneTree::Leaf(SavedPane {
                            agent: None,
                            kind: PaneKind::Terminal,
                            cwd: std::env::temp_dir(),
                            path: None,
                            session: None,
                            title: Some("match-new".into()),
                            served: None,
                        }),
                        pinned: false,
                        focused: 0,
                    }),
                });
                ws.on_next_workspace(&NextWorkspace, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "the row the search newly matches is stepped onto, \
                 not the wrapped one the captured walk holds"
            )
        });
        // The visit to "other" built its tab as a terminal the query
        // leaves no match for, so the row the run just stepped onto is
        // hidden again — the walk is rebuilt without it, and the next
        // step leaves the hidden workspace to the nearest drawn one,
        // never walking a row the sidebar no longer draws.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 0,
                "the row the visit hid is left, to the nearest drawn one"
            )
        });
    }

    /// A placement switch releases the rows the keyboard reads before
    /// any frame paints it: while the pointer holds the sidebar's
    /// freeze, switching to horizontal tabs leaves the held order in
    /// place until the panel-less paint releases it, and a shortcut
    /// arriving in between must not select from the held order — it
    /// follows the fresh order, the one the next frame draws.
    #[gpui::test]
    fn a_placement_switch_releases_the_held_order_before_the_shortcut(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;

        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("a", 30), space("b", 20), space("c", 10)],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // The pointer over the sidebar freezes the drawn order —
        // "a", "b", "c" — and a background reply makes "c" the
        // freshest one: the freeze keeps the rows still.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.workspace_order_hover(true, cx)));
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));
        cx.update(|_, cx| {
            ws.read_with(cx, |ws, cx| {
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the freeze holds the drawn order"
                )
            })
        });
        // The placement switches to horizontal and the shortcut arrives
        // before the frame that paints it — the freeze the panel-less
        // paint releases still held: workspace 1 follows the fresh
        // order's first row, "c", not the held order's "a".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Horizontal, cx);
                ws.go_to_workspace(1, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "the shortcut follows the order the next frame draws"
            )
        });
    }

    /// A preset that only switches the tab placement ends a run too:
    /// `apply_presentation` changes the placement itself, without
    /// `set_tab_layout`, and with the compact state the same on both
    /// sides — so the run ends there, before the preset's first
    /// repaint, not at it.
    #[gpui::test]
    fn a_preset_switching_to_horizontal_tabs_mid_run_ends_the_keyboard_run(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // As the compact-toggle test: "needs" waits, "works" runs and
        // "idle" rests, with Idle folded.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The run begins in the expanded panel: Next reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The preset switches to the horizontal strip with the compact
        // state unchanged on both sides — the placement switch alone
        // must end the run before the repaint.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let mut profiles = ws.presentation_snapshot(cx);
                profiles.current_mut().tab_layout = TabLayout::Horizontal;
                ws.apply_presentation(profiles, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert!(!ws.sidebar_compact, "the compact state is unchanged");
            assert!(
                ws.workspace_cycle.is_none(),
                "the placement switch ends the run before its repaint"
            )
        });
        draw(&mut cx);
        // The next step walks the strip's flat order and reaches
        // "idle", not the wrap to "needs" the captured run would take.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 2, "the strip's order is walked, not the run's")
        });
    }

    /// Switching between the vertical sidebar and the horizontal strip
    /// mid-run ends the run too, as a fold does: the two placements
    /// walk different orders — the sections' own, skipping the folded
    /// ones, and the flat drawn one — so a step would otherwise keep
    /// walking the order the switch took off the screen.
    #[gpui::test]
    fn switching_tab_placement_mid_run_ends_the_keyboard_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // "needs" waits, "works" runs and "idle" rests: with Idle
        // folded, the sections walk needs then works, while the
        // horizontal strip walks every row in the flat drawn order.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The run begins in the expanded panel: Next walks the drawn
        // sections — needs, works — and reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The strip takes the sidebar's place mid-run: the run ends, so
        // the next step walks the strip's flat order and reaches
        // "idle", not the wrap to "needs" the captured run would take.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx)));
        ws.read_with(&cx, |ws, _| {
            assert!(
                ws.workspace_cycle.is_none(),
                "the placement switch ends the run before its repaint"
            )
        });
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 2, "the strip's order is walked, not the run's")
        });
        // Switching back ends the run as well: the sections walk again,
        // and "idle", its section folded, steps to the drawn row
        // nearest forward — "needs".
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        ws.read_with(&cx, |ws, _| {
            assert!(
                ws.workspace_cycle.is_none(),
                "switching back ends the run before its repaint"
            )
        });
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 0,
                "the sidebar's order is walked, not the run's"
            )
        });
    }

    /// With horizontal tabs no vertical navigator draws, so the grouped
    /// walk never applies: the keyboard follows the flat drawn order, a
    /// folded section's workspace included — the walk reads the
    /// presentation the next frame draws from live state, not the one
    /// the last paint recorded, which no horizontal frame ever does.
    #[gpui::test]
    fn horizontal_tabs_walk_the_flat_order_under_grouping(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // "needs" waits, "works" runs and "idle" rests: with Idle
        // folded, the sections walk needs then works, while the flat
        // order walks every row.
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Horizontal, cx);
            })
        });
        draw(&mut cx);
        // The walk follows the flat order: Next reaches "works" and
        // then "idle", folded away — not the wrap to "needs" the
        // sections' walk would take.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx);
                ws.on_next_workspace(&NextWorkspace, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "the flat order walks the folded workspace, no panel draws sections"
            )
        });
    }

    /// A preset that swaps the expanded panel for the rail is walked as
    /// the rail right away, before its first repaint: the keyboard
    /// reads the presentation the next frame draws from live state, not
    /// the one the last paint recorded.
    #[gpui::test]
    fn the_rail_is_walked_before_its_first_paint_after_a_preset(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        // "needs" waits, "works" runs and "idle" rests, with Idle
        // folded: from "works" the sections wrap to "needs", while the
        // rail's flat order steps to "idle".
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces(&["needs", "works", "idle"]), 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(1, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The preset applies the rail and Next follows it in the same
        // update — the harness paints the window only at an update's
        // end, so the step runs before the preset's first repaint, with
        // the last paint still recording the expanded panel. From
        // "works" the rail's flat order steps to "idle"; the sections'
        // walk would wrap to "needs".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let mut profiles = ws.presentation_snapshot(cx);
                profiles.current_mut().workspace_visible = false;
                ws.apply_presentation(profiles, window, cx);
                assert!(ws.sidebar_compact, "the preset flipped the compact state");
                assert!(
                    !ws.tab_list.rail_shown.get(),
                    "no repaint drew the rail yet"
                );
                ws.on_next_workspace(&NextWorkspace, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "the rail's order is walked, not the sections'"
            )
        });
    }

    /// Renaming a workspace keeps its row where it was drawn, frozen or
    /// not: the freeze keys rows by the workspace's id, which a rename
    /// never touches, so the row stays frozen in its place under a
    /// sorted order instead of dropping to the end, and Manual never
    /// freezes at all — nothing moves a row there on its own.
    #[gpui::test]
    fn a_renamed_workspace_keeps_its_row(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        with_workspace(
            cx,
            vec![space("B", 30), space("A", 20), space("C", 10)],
            0,
            |ws, _window, cx| {
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2], "B, A, C");
                // The pointer over the sidebar freezes the drawn order.
                ws.workspace_order_hover(true, cx);
                // A background reply makes C the most active one: the
                // freeze holds the rows still.
                ws.spaces[2].last_active = 40;
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the frozen order holds"
                );
                // Renaming B, drawn first, keeps its row first instead of
                // dropping it to the end of the frozen order.
                ws.rename_workspace(0, "Z".into(), cx);
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
                assert_eq!(ws.spaces[0].name, "Z");

                // Manual never freezes: the rename keeps its row there too,
                // whatever a stamp does.
                cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual));
                ws.workspace_order_changed(cx);
                ws.workspace_order_hover(true, cx);
                ws.spaces[2].last_active = 50;
                ws.rename_workspace(1, "Y".into(), cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "Manual draws the saved order"
                );
                assert_eq!(ws.spaces[1].name, "Y");
            },
        );
    }

    /// Renaming behind an open switcher — the way the CLI
    /// (`gsd workspace rename beta delta`) and the sidebar's rename field
    /// rename, without going through the switcher — must reach the open
    /// switcher: its row takes the committed name, so the next refresh
    /// keeps it at its place (a row is keyed by its workspace's id)
    /// instead of dropping it and appending the renamed workspace as
    /// new, and Enter still opens the workspace the arrows picked.
    #[gpui::test]
    fn a_rename_behind_the_switcher_keeps_the_highlighted_row(cx: &mut TestAppContext) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("alpha"), space("beta"), space("gamma")],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The switcher opens on Workspaces; the arrows pick beta.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        // Beta is renamed behind the switcher, not through its own
        // rename: the CLI's and the sidebar field's commit path.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.rename_workspace(1, "delta".into(), cx)));
        cx.run_until_parked();
        // Before any background refresh: the rename itself told the
        // switcher the committed name, so the row the arrows picked
        // shows it.
        cx.update(|_, cx| assert_eq!(picked(&ws, cx), Some((1, "delta".into()))));
        // The next background refresh carries the committed names, as the
        // activity listener does for an open switcher.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                if let Some((Overlay::Palette(view), _)) = &ws.overlay {
                    let (view, rows) = (view.clone(), ws.workspace_rows(cx));
                    view.update(cx, |view, cx| view.set_workspaces(rows, cx));
                }
            })
        });
        draw(&mut cx);
        // Enter opens the workspace the arrows picked: the renamed one,
        // at the place its row kept.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.spaces[1].name, "delta");
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(
                ws.current, 1,
                "Enter opens the renamed workspace, not the row that took its place"
            );
        });
    }

    /// A workspace deleted behind the switcher (the CLI's `remove
    /// --force`) compacts the live indices, while the switcher's cached
    /// rows still hold the ones it opened with; the rename that follows
    /// (`gsd workspace rename gamma delta`) is given the live index, which
    /// would name another workspace's cached row (beta's). The rename
    /// matches the row by the workspace's id and the deletion refreshes
    /// the switcher's rows, so the highlighted row stays the workspace the
    /// arrows picked and Enter opens it.
    #[gpui::test]
    fn a_delete_then_rename_behind_the_switcher_keep_the_picked_row(cx: &mut TestAppContext) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("alpha"), space("beta"), space("gamma")],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The switcher opens on Workspaces; the arrows pick gamma.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        // Behind the switcher: alpha is removed (its live indices compact
        // to beta 0, gamma 1) and gamma is renamed through the live index
        // 1 — beta's cached one.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.rename_workspace(1, "delta".into(), cx)));
        cx.run_until_parked();
        // Before any background refresh: the deletion refreshed the
        // rows and the rename told them its committed name, so the
        // highlighted row shows it at the workspace's live index.
        cx.update(|_, cx| assert_eq!(picked(&ws, cx), Some((1, "delta".into()))));
        // The next background refresh carries the committed names, as the
        // activity listener does for an open switcher.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                if let Some((Overlay::Palette(view), _)) = &ws.overlay {
                    let (view, rows) = (view.clone(), ws.workspace_rows(cx));
                    view.update(cx, |view, cx| view.set_workspaces(rows, cx));
                }
            })
        });
        draw(&mut cx);
        // Enter opens the workspace the arrows picked: the renamed one,
        // not the row that took its cached index.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(
                ws.spaces[ws.current].name, "delta",
                "Enter opens the renamed workspace, not another row"
            );
        });
    }

    /// The switcher's own rename keeps working the same way: the row's
    /// pencil renames the highlighted workspace in place, a typed name
    /// another workspace has commits a unique one (`beta` → `alpha`
    /// commits `alpha 2`), and the row follows the committed name — its
    /// place kept through the next refresh, Enter opening the renamed
    /// workspace.
    #[gpui::test]
    fn the_switchers_own_rename_keeps_the_highlighted_row(cx: &mut TestAppContext) {
        use crate::features::palette::{Category, PaletteAction, PaletteEvent};

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("alpha"), space("beta"), space("gamma")],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The switcher opens on Workspaces; the arrows pick beta.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        // The switcher's own rename: its inline field commits the typed
        // name through the workspace (what its Enter emits), a name another
        // workspace has commits a unique one (`beta` → `alpha` commits
        // `alpha 2`), and the workspace tells the open switcher the
        // committed name.
        cx.update(|_, cx| {
            let beta = ws.read(cx).spaces[1].id;
            let view = match &ws.read(cx).overlay {
                Some((Overlay::Palette(view), _)) => view.clone(),
                _ => panic!("the switcher is open"),
            };
            view.update(cx, |_, cx| {
                cx.emit(PaletteEvent::Run(PaletteAction::RenameWorkspace {
                    id: beta,
                    name: "alpha".into(),
                }))
            });
        });
        cx.run_until_parked();
        // Before any background refresh: the workspace told the open
        // switcher the committed name itself, so the row the arrows
        // picked shows it, keeping its place.
        cx.update(|_, cx| assert_eq!(picked(&ws, cx), Some((1, "alpha 2".into()))));
        // The next background refresh carries the committed names, as the
        // activity listener does for an open switcher.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                if let Some((Overlay::Palette(view), _)) = &ws.overlay {
                    let (view, rows) = (view.clone(), ws.workspace_rows(cx));
                    view.update(cx, |view, cx| view.set_workspaces(rows, cx));
                }
            })
        });
        draw(&mut cx);
        // Enter opens the workspace the arrows picked: the renamed one,
        // under its committed name.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.spaces[1].name, "alpha 2");
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(
                ws.current, 1,
                "Enter opens the renamed workspace, not another row claiming its name"
            );
        });
    }

    /// Workspaces that come while the sidebar is frozen append at the end
    /// of the frozen rows, in arrival order: every draw re-sorts what came
    /// during the freeze by the fresh order, which would move a row
    /// already drawn under the pointer when a later one sorts ahead of it.
    #[gpui::test]
    fn workspaces_coming_under_a_frozen_sidebar_append_in_arrival_order(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.opened = opened;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        with_workspace(cx, vec![space("A", 100)], 0, |ws, _window, cx| {
            assert_eq!(ws.drawn_workspace_order(cx), vec![0]);
            // The pointer over the sidebar freezes the rows as drawn.
            ws.workspace_order_hover(true, cx);
            // B comes: it appends after A. C comes next: it appends after
            // B — the fresh order (C, B, A under Recently opened) would
            // otherwise move B, already drawn, under the pointer.
            ws.push_space(Some("B".into()), std::env::temp_dir(), cx);
            ws.spaces[1].opened = 200;
            assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1], "A, then B");
            ws.push_space(Some("C".into()), std::env::temp_dir(), cx);
            ws.spaces[2].opened = 300;
            assert_eq!(
                ws.drawn_workspace_order(cx),
                vec![0, 1, 2],
                "arrival order: A, B, then C"
            );
            // The pointer leaves: the fresh order applies.
            ws.workspace_order_hover(false, cx);
            assert_eq!(ws.drawn_workspace_order(cx), vec![2, 1, 0]);
        });
    }

    /// While the sections are grouped and frozen, a workspace created
    /// appends at the end of the section its status puts it in, in
    /// arrival order — a later arrival never moves an earlier one —
    /// the same rule the flat order's freeze follows
    /// ([`Self::push_space`],
    /// [`gentle_core::workspace_groups::FrozenSections`]).
    #[gpui::test]
    fn workspaces_coming_under_frozen_sections_append_in_arrival_order(cx: &mut TestAppContext) {
        use gentle_core::workspace_groups::{GroupStatus, GroupedSection, WorkspaceGroupBy};
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::{workspace_group, workspace_order};
        let space = |name: &str, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.opened = opened;
            space
        };
        cx.update(|cx| {
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened));
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        with_workspace(cx, vec![space("A", 100)], 0, |ws, _window, cx| {
            let idle = |spaces: &[usize]| {
                vec![GroupedSection {
                    status: GroupStatus::Idle,
                    spaces: spaces.to_vec(),
                }]
            };
            // One idle workspace: one Idle section.
            assert_eq!(
                ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                idle(&[0])
            );
            // The pointer over the sidebar freezes the sections as drawn.
            ws.workspace_order_hover(true, cx);
            // B comes, idle: it appends after A, in Idle. C comes next,
            // idle: it appends after B — the fresh order (C, B, A under
            // Recently opened) would otherwise move B, already drawn,
            // under the pointer.
            ws.push_space(Some("B".into()), std::env::temp_dir(), cx);
            ws.spaces[1].opened = 200;
            assert_eq!(
                ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                idle(&[0, 1]),
                "A, then B in Idle"
            );
            ws.push_space(Some("C".into()), std::env::temp_dir(), cx);
            ws.spaces[2].opened = 300;
            assert_eq!(
                ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                idle(&[0, 1, 2]),
                "arrival order: A, B, then C, all in Idle"
            );
            // The pointer leaves: the fresh sections apply.
            ws.workspace_order_hover(false, cx);
            assert_eq!(
                ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                idle(&[2, 1, 0])
            );
        });
    }

    /// Dragging a workspace while the list is sorted first makes the shown
    /// order the manual one, then moves in it, and switches the setting back
    /// to Manual — saved in `settings.json` (isolated: the save writes the
    /// data dir).
    #[gpui::test]
    fn a_drag_while_sorted_becomes_manual_and_saves_it(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        if crate::features::workspace::isolate_test_homes(
            "features::workspace::spaces::tests::a_drag_while_sorted_becomes_manual_and_saves_it",
        ) {
            return;
        }
        // Created B (100), then A (200), then C (50): Recently opened draws
        // A, B, C.
        let mut b = Space::new("B".into(), std::env::temp_dir());
        b.opened = 100;
        let mut a = Space::new("A".into(), std::env::temp_dir());
        a.opened = 200;
        let mut c = Space::new("C".into(), std::env::temp_dir());
        c.opened = 50;
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        with_workspace(cx, vec![b, a, c], 0, |ws, window, cx| {
            assert_eq!(ws.drawn_workspace_order(cx), vec![1, 0, 2]);
            // Drag B (saved index 0) onto C (saved index 2), as the
            // sidebar's drop handler hands the indices over: the shown
            // order A, B, C becomes the manual one first, then the move
            // lands in it, giving A, C, B.
            ws.drop_workspace_on_row(0, 2, window, cx);
            let names: Vec<&str> = ws.spaces.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(names, ["A", "C", "B"]);
            // The shown workspace moved with its workspace.
            assert_eq!(ws.current, 2);
            // The setting switched to Manual, in force and on disk.
            assert_eq!(workspace_order::choice(cx), WorkspaceOrder::Manual);
            assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
            let path = crate::shared::themes::store_path().expect("the isolated data dir");
            let saved = crate::shared::themes::read_key(&path, "workspaceOrder");
            assert_eq!(saved, Some(serde_json::json!("manual")));
        });
    }

    /// Repeated Next / Previous workspace walk every workspace once per
    /// round: a visit updates the stamp the sorted orders read, so each
    /// step would otherwise re-sort the list it is walking (under Last
    /// activity, Next, Next would bounce between two workspaces and never
    /// reach the third). A run walks the order drawn when it began; another
    /// switch, a change in the workspace list or in the order setting ends
    /// it.
    #[gpui::test]
    fn repeated_next_workspace_walks_the_whole_list(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        with_workspace(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            |ws, window, cx| {
                let mut seen = Vec::new();
                for _ in 0..3 {
                    ws.on_next_workspace(&NextWorkspace, window, cx);
                    seen.push(ws.current);
                }
                assert_eq!(seen, [1, 2, 0], "a round visits every workspace");
                for expected in [2, 1] {
                    ws.on_prev_workspace(&PrevWorkspace, window, cx);
                    assert_eq!(ws.current, expected);
                }
                // Another switch ends the run: the next step starts a new
                // one from the order drawn then. The stamps say C was
                // visited last, B before it, A before that.
                ws.spaces[0].last_active = 1;
                ws.spaces[1].last_active = 2;
                ws.spaces[2].last_active = 3;
                ws.select_workspace(2, window, cx);
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 1,
                    "the order drawn now (C, B, A), not the ended run's"
                );
            },
        );
    }

    /// Two workspaces can share a name — a hand-edited `workspaces.json`;
    /// the app itself never writes one. Each keeps its own frozen place:
    /// the freeze keys rows by each workspace's stable id, so a replay
    /// matches the same row again, never the first one with the same
    /// name. A fresh order that is not the saved list's own shows it.
    #[gpui::test]
    fn duplicate_names_keep_their_own_frozen_places(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // A (20), A (30), B (10): Last activity draws the second A first.
        with_workspace(
            cx,
            vec![space("A", 20), space("A", 30), space("B", 10)],
            0,
            |ws, _window, cx| {
                assert_eq!(ws.drawn_workspace_order(cx), vec![1, 0, 2]);
                // The pointer over the sidebar freezes the drawn order.
                ws.workspace_order_hover(true, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![1, 0, 2],
                    "the freeze holds the rows it froze, the two equal ones included"
                );
                // A later stamp doesn't swap the two equal rows under the
                // pointer.
                ws.spaces[0].last_active = 40;
                assert_eq!(ws.drawn_workspace_order(cx), vec![1, 0, 2]);
                // Leaving applies the fresh order again.
                ws.workspace_order_hover(false, cx);
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
            },
        );
    }

    /// Deleting one of two workspaces that share a name takes only that
    /// row's frozen place with it: the survivor keeps its own place,
    /// instead of both leaving the freeze and the survivor drawing after
    /// the rows it was frozen ahead of.
    #[gpui::test]
    fn deleting_one_of_two_equal_names_keeps_the_survivors_place(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // A (20), A (30), B (10), drawn as the second A, the first A, B.
        with_workspace(
            cx,
            vec![space("A", 20), space("A", 30), space("B", 10)],
            1,
            |ws, window, cx| {
                assert_eq!(ws.drawn_workspace_order(cx), vec![1, 0, 2]);
                ws.workspace_order_hover(true, cx);
                // The first A in the saved list is deleted — the row drawn
                // second; the survivor — drawn first — keeps the first
                // frozen place.
                ws.delete_workspace(0, window, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1],
                    "the surviving A keeps the first frozen place, B after it"
                );
                assert_eq!(ws.spaces[0].name, "A");
            },
        );
    }

    /// A deleted workspace's id leaves the drawn order with it — ids are
    /// never reused — so a new workspace of the same name appends at the
    /// end instead of taking the gone row's frozen place, and a rename
    /// onto the name keeps the renamed row's place without drawing any
    /// row twice.
    #[gpui::test]
    fn a_deleted_workspace_leaves_its_frozen_place(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // B goes; another B comes: it appends after C, not between A and C.
        with_workspace(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            |ws, window, cx| {
                ws.workspace_order_hover(true, cx);
                ws.delete_workspace(1, window, cx);
                ws.push_space(Some("B".into()), std::env::temp_dir(), cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "A, C, then the new B — not the deleted B's place"
                );
            },
        );
        // B goes; A is renamed to B: A's row keeps its place, once.
        with_workspace(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            |ws, window, cx| {
                ws.workspace_order_hover(true, cx);
                ws.delete_workspace(1, window, cx);
                ws.rename_workspace(0, "B".into(), cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1],
                    "the renamed row keeps its place, each row once"
                );
                assert_eq!(ws.spaces[0].name, "B");
            },
        );
    }

    /// Changing the order setting repaints the workspace without a
    /// freeze: unfrozen, the frozen view compares the new order against
    /// itself and so cannot report the change it must draw. The change
    /// runs the way the real one does — the global the settings UI sets,
    /// observed the way the Workspace observes it — and the new order
    /// draws at once.
    #[gpui::test]
    fn an_order_setting_change_repaints_without_a_freeze(cx: &mut TestAppContext) {
        use std::cell::Cell;

        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        let captured: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::default();
        let out = captured.clone();
        let sink = out.clone();
        with_workspace(
            cx,
            vec![space("A", 10), space("B", 20)],
            0,
            move |_, _window, cx| {
                // No pointer ever entered the sidebar, so no freeze holds.
                *sink.borrow_mut() = Some(cx.entity());
            },
        );
        drop(out);
        let workspace = captured.borrow_mut().take().unwrap();
        let notified = Rc::new(Cell::new(0usize));
        let seen = notified.clone();
        // Kept alive past the update: the notify it observes is an
        // effect, flushed when the update ends.
        let mut subscriptions = Vec::new();
        cx.update(|cx| {
            subscriptions.push(cx.observe(&workspace, move |_, _| seen.set(seen.get() + 1)));
            // The observer the real Workspace registers on the order's
            // global, driving the change the way Configuration's choice
            // does.
            subscriptions.push(workspace.update(cx, |_, cx| {
                cx.observe_global::<workspace_order::Choice>(|ws, cx| {
                    ws.workspace_order_changed(cx)
                })
            }));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        assert_eq!(
            notified.get(),
            1,
            "the observer repaints even without a frozen snapshot"
        );
        cx.update(|cx| {
            workspace.update(cx, |ws, cx| {
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![1, 0],
                    "the new order draws at once"
                );
            });
        });
    }

    /// A setting change drops the order the last frame painted: the
    /// user asked for a new order, so a pointer entering the sidebar
    /// before the next paint freezes the new setting's fresh order,
    /// not the previous setting's the painted seed still holds.
    #[gpui::test]
    fn a_setting_change_leaves_no_painted_seed_for_the_next_entry(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space.opened = opened;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        with_workspace(
            cx,
            vec![
                space("A", 30, 100),
                space("B", 20, 300),
                space("C", 10, 200),
            ],
            0,
            |ws, _window, cx| {
                // The sidebar paints under Last activity: A, B, C.
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
                ws.note_workspace_order_drawn(cx);
                // The setting changes to Recently opened and applies at
                // once: B, C, A — before any frame paints it.
                cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened));
                ws.workspace_order_changed(cx);
                assert_eq!(ws.drawn_workspace_order(cx), vec![1, 2, 0]);
                // The pointer enters the sidebar before the next paint:
                // the freeze holds the new setting's order, not the
                // previous one's painted seed.
                ws.workspace_order_hover(true, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![1, 2, 0],
                    "the entry freezes the new setting's order"
                );
            },
        );
    }

    /// A menu opened from the sidebar (a right-click, a row's +) occludes
    /// the panel, so the pointer reports gone: the freeze holds while
    /// the menu is open — the rows stay where the click found them —
    /// and the next genuine leave applies the fresh order again.
    #[gpui::test]
    fn a_menu_opened_from_the_sidebar_keeps_the_freeze(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        use gpui_kit::{point, px};
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        with_workspace(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            |ws, window, cx| {
                ws.workspace_order_hover(true, cx);
                // A background reply would make C the most active one.
                ws.spaces[2].last_active = 40;
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the frozen order holds"
                );
                // The right-click opens the workspace menu: the popup
                // occludes the panel, which reports the pointer gone.
                ws.open_owned_menu(
                    "test-freeze-menu",
                    point(px(1.), px(1.)),
                    |menu, _, _| menu,
                    window,
                    cx,
                );
                assert!(ws.popups_open());
                ws.workspace_order_hover(false, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the menu's occlusion doesn't end the freeze"
                );
                // The menu closes while the pointer is outside the panel —
                // here no panel ever drew, so the held leave settles the
                // way gpui's own hover state would: it applies the fresh
                // order, without any further hover arriving (gpui already
                // reported the pointer gone, so it reports nothing more).
                ws.close_menu(window, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![2, 0, 1],
                    "closing the menu releases the leave its occlusion reported"
                );
            },
        );
    }

    /// Tab activity ends a run of Next / Previous workspace: the run
    /// walks the order drawn when it began, and a reply finishing in any
    /// workspace (a tab's activity stamp, not the visit's own) changes
    /// that order — so the next step starts a new run from the order
    /// drawn then, instead of walking an order the sidebar no longer
    /// shows.
    #[gpui::test]
    fn tab_activity_ends_a_next_previous_run(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let tab = |id: usize| Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                stamps: Default::default(),
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Terminal,
                    cwd: std::env::temp_dir(),
                    path: None,
                    session: None,
                    title: None,
                    served: None,
                    agent: None,
                }),
                pinned: false,
                focused: 0,
            }),
        };
        let space = |name: &str, last_active: u64, tabs: Vec<Tab>| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space.tabs = tabs;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // Drawn A, B, C; C is shown and B holds a tab.
        with_workspace(
            cx,
            vec![
                space("A", 30, Vec::new()),
                space("B", 20, vec![tab(500)]),
                space("C", 10, Vec::new()),
            ],
            2,
            |ws, window, cx| {
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
                // Next starts a run: it goes to A, capturing the order
                // drawn then (whose next step is B).
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 0);
                // The visit stamped A with the wall clock's second, which
                // can tie with B's tab stamp when both land in the same
                // millisecond — and the tie keeps A first, as though the
                // reply never ended the order it draws. Pin A's visit to a
                // known value, so only B's touch decides the order.
                ws.spaces[0].last_active = 30;
                // B's agent finishes a reply: the tab's activity stamp is
                // newer than every visit, so B draws first now — the row
                // above A on the screen.
                ws.touch_tab(500, cx);
                assert_eq!(ws.drawn_workspace_order(cx), vec![1, 0, 2]);
                // The run ended with the stamp: the next step follows the
                // order drawn now, so from A it goes to C — the captured
                // order would have gone to B, below A on no screen.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 2,
                    "the run ended with the stamp; the next step walks the order drawn now"
                );
            },
        );
    }

    /// A drag that starts outside the sidebar never reports hover — gpui
    /// computes hover as no-active-drag — so its move over the panel
    /// engages the freeze itself: the rows hold still until the drag ends,
    /// wherever it started, and the mouse-up paths decide as they do for
    /// a drag that began over the panel.
    #[gpui::test]
    fn a_drag_from_outside_engages_the_freeze_as_it_enters(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // Drawn A, B, C; no pointer ever entered, the drag started in the
        // body and its move brought it over the panel.
        with_workspace(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            |ws, _window, cx| {
                ws.workspace_order_drag_over_panel(true, cx);
                // A background reply would make C the most active one: the
                // freeze holds the rows under the drag.
                ws.spaces[2].last_active = 40;
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the drag holds the rows still"
                );
                // The drag ends over the panel: the freeze holds until the
                // pointer leaves.
                ws.workspace_order_drag_ended(true, cx);
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
                ws.workspace_order_hover(false, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![2, 0, 1],
                    "leaving applies the fresh order"
                );
                // Ending outside applies the fresh order at once.
                ws.workspace_order_drag_over_panel(true, cx);
                ws.workspace_order_drag_ended(false, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![2, 0, 1],
                    "a drag ending outside applies the fresh order"
                );
                // Manual never freezes, a drag included.
                cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual));
                ws.workspace_order_changed(cx);
                ws.workspace_order_drag_over_panel(true, cx);
                ws.spaces[0].last_active = 90;
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "Manual draws the saved order"
                );
            },
        );
    }

    /// A drag that starts outside the sidebar engages the grouped
    /// sections' freeze at the same moment it engages the flat order's
    /// ([`Workspace::workspace_order_drag_over_panel`]): the move over the
    /// panel freezes both, so a section's rows hold still under the
    /// pointer until the drag ends, and the same mouse-up paths decide
    /// its end as they do for the flat order.
    #[gpui::test]
    fn a_drag_from_outside_engages_the_grouped_sections_freeze_too(cx: &mut TestAppContext) {
        use gentle_core::workspace_groups::{GroupStatus, GroupedSection, WorkspaceGroupBy};
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::{workspace_group, workspace_order};
        let space = |name: &str, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.opened = opened;
            space
        };
        cx.update(|cx| {
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened));
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        // Drawn A, B; no pointer ever entered, the drag started in the
        // body and its move brought it over the panel.
        with_workspace(
            cx,
            vec![space("A", 100), space("B", 50)],
            0,
            |ws, _window, cx| {
                let idle = |spaces: &[usize]| {
                    vec![GroupedSection {
                        status: GroupStatus::Idle,
                        spaces: spaces.to_vec(),
                    }]
                };
                ws.workspace_order_drag_over_panel(true, cx);
                assert!(
                    ws.grouped_view.drag_active(),
                    "the move over the panel engages the sections freeze"
                );
                // Behind the drag, B becomes the newest one: the frozen
                // sections hold.
                ws.spaces[1].opened = 200;
                assert_eq!(
                    ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                    idle(&[0, 1]),
                    "the drag holds the sections still"
                );
                // The drag ends over the panel: the freeze holds until
                // the pointer leaves.
                ws.workspace_order_drag_ended(true, cx);
                assert_eq!(
                    ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                    idle(&[0, 1])
                );
                ws.workspace_order_hover(false, cx);
                assert_eq!(
                    ws.drawn_group_sections(&ws.fresh_workspace_products(cx), cx),
                    idle(&[1, 0]),
                    "leaving applies the fresh sections"
                );
            },
        );
    }

    /// A workspace created behind an open switcher (the CLI's
    /// `gsd workspace create`) joins it at once, appended at the end of
    /// its rows, instead of waiting for the next activity refresh — and
    /// the switch to it does not steal the keyboard: the switcher keeps
    /// it, its category, search and selection untouched, so the keys
    /// reach the new workspace's row without any click.
    #[gpui::test]
    fn a_workspace_created_behind_an_open_switcher_joins_it(cx: &mut TestAppContext) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(cx, vec![space("alpha"), space("beta")], 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        // `gsd workspace create gamma` runs behind the open switcher.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.create_workspace(Some("gamma".into()), std::env::temp_dir(), window, cx)
            })
        });
        cx.run_until_parked();
        draw(&mut cx);
        // The switcher kept the keyboard: two steps down reach the new
        // workspace's row only because it is listed.
        cx.simulate_keystrokes("down down");
        cx.update(|_, cx| assert_eq!(picked(&ws, cx), Some((2, "gamma".into()))));
        // Enter opens it.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(
                ws.spaces[ws.current].name, "gamma",
                "the switcher lists the workspace created behind it"
            );
        });
    }

    /// The create row's action is bound to the folder it shows: the
    /// switcher keeps its open-time root, so a current-workspace change
    /// behind it (deleting the current one switches to another, another
    /// folder) never leaves the row naming one folder while Enter creates
    /// in another. The typed query and the highlight stay on the create
    /// row through the deletion's refresh.
    #[gpui::test]
    fn enter_creates_the_workspace_in_the_folder_the_create_row_shows(cx: &mut TestAppContext) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let alpha_folder = Folder::new("create-row-alpha");
        let beta_folder = Folder::new("create-row-beta");
        let alpha = Space::new("alpha".into(), alpha_folder.0.clone());
        let beta = Space::new("beta".into(), beta_folder.0.clone());
        let (ws, mut cx) = drawn_workspaces(cx, vec![alpha, beta], 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The switcher opens on Workspaces; a typed name no workspace has
        // puts the create row, rooted at the current folder, on top.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        cx.simulate_input("delta");
        draw(&mut cx);
        // Behind the switcher: the current workspace is removed, so the
        // app switches to the other one — another folder. The row the
        // highlight sits on is still the create row (no workspace row),
        // with the query it took.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx)));
        cx.run_until_parked();
        draw(&mut cx);
        cx.update(|_, cx| {
            assert_eq!(picked(&ws, cx), None, "the highlight is on the create row");
            assert_eq!(ws.read(cx).current, 0);
            assert_eq!(ws.read(cx).root(), beta_folder.0);
        });
        // Enter runs the create row: the workspace it makes is rooted at
        // the folder that row shows — the one the switcher opened on — not
        // the one the deletion switched to.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(ws.spaces[ws.current].name, "delta");
            assert_eq!(
                ws.spaces[ws.current].root, alpha_folder.0,
                "the workspace is created in the folder the create row shows"
            );
        });
    }

    /// A focused pane whose folder differs from the workspace root — an
    /// agent tab in a worktree, a terminal that `cd`'d — names the create
    /// row's folder, and Enter creates the workspace there: the focused
    /// pane's folder, as New tab and the explorer follow, not the root.
    #[gpui::test]
    fn the_create_row_creates_in_the_focused_panes_folder(cx: &mut TestAppContext) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let alpha_folder = Folder::new("create-pane-alpha");
        let worktree_folder = Folder::new("create-pane-worktree");
        let alpha = Space::new("alpha".into(), alpha_folder.0.clone());
        let (ws, mut cx) = drawn_workspaces(cx, vec![alpha], 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The focused pane is an agent tab in another folder (a branch's
        // worktree).
        cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.update(cx, |ws, cx| {
                ws.open_tab(
                    PaneKind::Agent,
                    worktree_folder.0.clone(),
                    None,
                    None,
                    window,
                    cx,
                );
            });
        });
        draw(&mut cx);
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).active_cwd(cx),
                worktree_folder.0,
                "the focused pane works in the worktree, not the root"
            );
        });
        // The switcher opens on Workspaces; the create row the search
        // draws names the focused pane's folder.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        cx.simulate_input("delta");
        draw(&mut cx);
        cx.update(|_, cx| {
            let (detail, root) = create_row(&ws, cx).expect("the search draws a create row");
            assert_eq!(
                root, worktree_folder.0,
                "the create row's action creates in the focused pane's folder"
            );
            assert!(
                detail.ends_with(
                    worktree_folder
                        .0
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .as_ref()
                ),
                "the create row names the focused pane's folder: {detail}"
            );
        });
        // Enter runs the create row: the workspace lands in the folder the
        // row shows — the focused pane's, not the workspace root.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(&mut cx);
        ws.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(ws.spaces[ws.current].name, "delta");
            assert_eq!(
                ws.spaces[ws.current].root, worktree_folder.0,
                "the workspace is created in the focused pane's folder"
            );
        });
    }

    /// An inline rename in the switcher keys its edit by the workspace's
    /// id: a workspace deleted behind the switcher (the CLI's
    /// `remove --force`) compacts the live indices while the edit runs,
    /// so committing names the workspace the pencil clicked — not the
    /// row that took the index the edit began with — through the
    /// editor's whole path: the field, the typing, Enter.
    #[gpui::test]
    fn an_inline_rename_survives_a_deletion_behind_the_switcher(cx: &mut TestAppContext) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("alpha"), space("beta"), space("gamma")],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        // The pencil on gamma (saved index 2) starts the inline edit.
        let view = cx.update(|_, cx| match &ws.read(cx).overlay {
            Some((Overlay::Palette(view), _)) => view.clone(),
            _ => panic!("the switcher is open"),
        });
        let gamma = ws.read_with(&cx, |ws, _| ws.spaces[2].id);
        view.update_in(&mut cx, |view, window, cx| {
            view.start_rename(gamma, window, cx)
        });
        // Alpha is deleted behind the switcher: the saved indices
        // compact to beta 0, gamma 1.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx)));
        cx.run_until_parked();
        draw(&mut cx);
        // The typing and Enter go through the editor itself; the edit
        // names gamma, wherever the deletion moved it.
        cx.simulate_input("delta");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(
                ws.overlay.is_some(),
                "the switcher stays open through its own rename"
            );
            assert_eq!(
                ws.spaces[1].name, "delta",
                "the edit names gamma, not the row that took its stale index"
            );
            assert_eq!(ws.spaces[0].name, "beta");
        });
    }

    /// A menu opened from the drawn panel occludes it, so gpui reports
    /// the pointer gone while it never left: the leave is held pending
    /// instead of ending the freeze. Dismissed with the pointer still
    /// over the panel, the freeze keeps holding — settled against the
    /// panel's real bounds, since gpui itself reports nothing more;
    /// dismissed with the pointer outside, the held leave applies the
    /// fresh order at once. Real pointer events drive the sequence.
    #[gpui::test]
    fn a_menu_dismissed_over_the_drawn_panel_holds_and_outside_releases(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let outside = point(panel.right() + px(200.), panel.center().y);

        // The pointer enters: the order freezes as it is drawn.
        move_to(&mut cx, inside);
        assert_eq!(drawn(&cx), vec![0, 1, 2]);
        // A background reply would make C first: the freeze holds.
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the freeze holds under the pointer"
        );

        // The right-click menu opens; its occlusion reports the pointer
        // gone — a leave held, not applied. The pointer then really
        // leaves, and the menu is dismissed there: the held leave applies
        // at once, with no further hover ever arriving.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_owned_menu(
                    "test-freeze-menu",
                    point(px(1.), px(1.)),
                    |menu, _, _| menu,
                    window,
                    cx,
                )
            })
        });
        move_to(&mut cx, outside);
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the occluded leave doesn't end the freeze while the menu is open"
        );
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_menu(window, cx)));
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "dismissing the menu outside the panel applies the leave it swallowed"
        );

        // Back over the panel, a new freeze; the menu opens again and the
        // pointer leaves and returns while it is open — the held leave is
        // withdrawn by the return — so dismissing it with the pointer
        // over the panel keeps the freeze holding.
        move_to(&mut cx, inside);
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "a new freeze holds the fresh order"
        );
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_owned_menu(
                    "test-freeze-menu",
                    point(px(1.), px(1.)),
                    |menu, _, _| menu,
                    window,
                    cx,
                )
            })
        });
        move_to(&mut cx, outside);
        move_to(&mut cx, inside);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_menu(window, cx)));
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "dismissing the menu with the pointer over the panel keeps the freeze"
        );
        // The next genuine leave applies the fresh order as before.
        move_to(&mut cx, outside);
        assert_eq!(drawn(&cx), vec![2, 0, 1]);
    }

    /// The vertical tab panel's removal — here by switching to horizontal
    /// tabs; hiding the navigator does the same — leaves no element to
    /// report hover or mouse-up, so a freeze it held would hold forever:
    /// the panel's absence releases it. Under Manual the same removal
    /// clears the pointer's place, so sorting again doesn't freeze an
    /// order with the pointer nowhere near a panel.
    #[gpui::test]
    fn switching_to_horizontal_tabs_releases_the_freeze(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);

        // The pointer over the panel freezes the drawn order.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.workspace_order_hover(true, cx)));
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the freeze holds the rows while the pointer is over the panel"
        );

        // Horizontal tabs: the panel stops being drawn, and the next draw
        // releases the freeze — no hover or mouse-up can arrive to end it.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx)));
        draw(&mut cx);
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "the order draws fresh once the panel is gone"
        );

        // Under Manual the same removal clears the pointer's place: the
        // panel held the pointer when it went, and sorting again must not
        // freeze at once on that stale word.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.workspace_order_hover(false, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.workspace_order_changed(cx)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.workspace_order_hover(true, cx)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx)));
        draw(&mut cx);
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.workspace_order_changed(cx)));
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[1].last_active = 90));
        assert_eq!(
            drawn(&cx),
            vec![1, 2, 0],
            "sorting again after the removal draws the fresh order, not a stale freeze"
        );
    }

    /// Once a drag's move over the panel has engaged the freeze, later
    /// moves over it are a no-op: the freeze holds the rows still —
    /// whatever the fresh order comes to say behind it — until the drag
    /// ends, and ending outside applies that fresh order.
    #[gpui::test]
    fn drag_moves_after_engagement_change_nothing(cx: &mut TestAppContext) {
        use gentle_core::workspaces::WorkspaceOrder;

        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        with_workspace(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            |ws, _window, cx| {
                ws.workspace_order_drag_over_panel(true, cx);
                assert!(ws.workspace_order_view.drag_active());
                // Behind the drag, C becomes the most active one: the
                // freeze holds.
                ws.spaces[2].last_active = 40;
                // Later moves over the panel — however many, whatever
                // changed behind them — move nothing.
                ws.workspace_order_drag_over_panel(true, cx);
                ws.workspace_order_drag_over_panel(true, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the engaged freeze holds the rows under the drag"
                );
                // The drag's end decides as before: outside, the fresh
                // order applies.
                ws.workspace_order_drag_ended(false, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![2, 0, 1],
                    "ending outside applies the fresh order"
                );
            },
        );
    }

    /// A popup handing straight over to another occluder — the workspace
    /// menu's **Badge…** opening the badge picker — keeps holding the
    /// leave the menu's occlusion reported: the picker occludes the panel
    /// just the same, and gpui's own hover state was consumed, so no
    /// hover arrives until the picker closes. Settled then against where
    /// the pointer really is: dismissed outside, the held leave applies
    /// at once and the order unfreezes, instead of sticking until the
    /// pointer crosses the sidebar again.
    #[gpui::test]
    fn a_badge_picker_handed_over_from_the_menu_releases_the_leave_when_dismissed_outside(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use super::menu::WorkspaceMenuSource;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let outside = point(panel.right() + px(200.), panel.center().y);

        // The pointer enters: the order freezes as it is drawn.
        move_to(&mut cx, inside);
        assert_eq!(drawn(&cx), vec![0, 1, 2]);
        // A background reply would make C first.
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The right-click menu opens where the pointer rests, occluding
        // it: a move within its area reports the panel gone — a leave held
        // pending, not applied.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_workspace_menu(0, WorkspaceMenuSource::SidebarRow, inside, window, cx)
            })
        });
        draw(&mut cx);
        move_to(&mut cx, point(inside.x + px(5.), inside.y + px(5.)));

        // Badge… hands the menu's occlusion over to the picker: the rows
        // keep holding, and the leave with them.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_badge_picker(
                    super::super::badge::BadgeTarget::Workspace(0),
                    inside,
                    window,
                    cx,
                )
            })
        });
        assert_eq!(drawn(&cx), vec![0, 1, 2], "the handover keeps the freeze");

        // Dismissed outside: the held leave applies at last — no hover
        // arrives for a pointer that already left.
        move_to(&mut cx, outside);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_badge_picker(window, cx)));
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "the picker's close settles the leave the menu reported"
        );
    }

    /// The delete confirm dialog is another occluder the menu hands over
    /// to: it swallows the panel's hover just the same, so the leave the
    /// menu reported stays held while it is open — and settles from the
    /// panel's painted bounds once the pointer moves to the dialog's
    /// confirm button, outside the panel. Confirmed there, the order is
    /// unfrozen and the fresh one draws with the deletion.
    #[gpui::test]
    fn a_delete_dialog_handed_over_from_the_menu_releases_the_leave_when_confirmed_outside(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use super::menu::WorkspaceMenuSource;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let outside = point(panel.right() + px(200.), panel.center().y);

        // The pointer enters: the order freezes as it is drawn.
        move_to(&mut cx, inside);
        assert_eq!(drawn(&cx), vec![0, 1, 2]);
        // A background reply would make C first.
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The right-click menu opens where the pointer rests, occluding
        // it: a move within its area reports the panel gone — a leave held
        // pending, not applied.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_workspace_menu(0, WorkspaceMenuSource::SidebarRow, inside, window, cx)
            })
        });
        draw(&mut cx);
        move_to(&mut cx, point(inside.x + px(5.), inside.y + px(5.)));

        // Delete opens the confirm dialog — another occluder — and the
        // menu dismisses with the pointer inside the panel: the leave the
        // menu reported stays held through the handover.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.confirm_delete_workspace(0, window, cx));
            ws.update(cx, |ws, cx| ws.close_menu(window, cx));
        });
        assert_eq!(drawn(&cx), vec![0, 1, 2], "the handover keeps the freeze");

        // The pointer moves to the dialog's confirm button, outside the
        // panel: no hover arrives — the panel's hover state was consumed —
        // so the next frame settles the held leave from the panel's
        // painted bounds.
        move_to(&mut cx, outside);
        draw(&mut cx);
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "the pointer outside the panel settles the leave the dialog's handover holds"
        );

        // Confirmed (the dialog's ok runs the deletion): A goes and the
        // fresh order of what is left draws, nothing holding it.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx));
            window.close_dialog(cx);
        });
        draw(&mut cx);
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.spaces.len(), 2, "the confirmed dialog deleted A");
            assert_eq!(
                ws.drawn_workspace_order(cx),
                vec![1, 0],
                "nothing holds the order after the confirmation"
            );
        });
    }

    /// Entering the sidebar freezes the order on screen, not the freshly
    /// computed one: a background reply between the last paint and the
    /// pointer's entry has already moved the fresh order, but the rows
    /// haven't moved yet — the entry must not move them either. The fresh
    /// order applies when the pointer leaves.
    #[gpui::test]
    fn entering_freezes_the_order_the_last_frame_drew(cx: &mut TestAppContext) {
        use gpui_kit::InputEvent as _;
        use gpui_kit::{Modifiers, MouseMoveEvent, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let outside = point(panel.right() + px(200.), panel.center().y);

        // The last frame drew A, B, C.
        assert_eq!(drawn(&cx), vec![0, 1, 2]);
        // A background reply in C asks for a repaint, and the pointer
        // enters over A's displayed row before that frame: both in one
        // update, the entry dispatched before it — the race the freeze
        // guards. The fresh order turns (C, A, B) while the screen
        // still shows A, B, C.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.spaces[2].last_active = 40;
                cx.notify();
            });
            window.dispatch_event(
                MouseMoveEvent {
                    position: inside,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
        });
        cx.run_until_parked();
        // The freeze seeds from the order the last frame drew, so no row
        // moves under the stationary pointer.
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the entry freezes the order on screen, not the fresh one"
        );
        // The repaint the reply asked for draws the frozen order too.
        draw(&mut cx);
        assert_eq!(drawn(&cx), vec![0, 1, 2]);
        // The pointer leaves: the fresh order applies at last.
        move_to(&mut cx, outside);
        assert_eq!(drawn(&cx), vec![2, 0, 1]);
    }

    /// The order the freeze seeds from on entry is the last one a frame
    /// painted — never one a pointer transition recorded without a
    /// paint. A leave applies the fresh order and a re-entry follows
    /// before the repaint that would show it: both within one update,
    /// the new freeze must hold the order on screen, not the fresh one
    /// nothing has drawn yet, or the repaint would move the rows under
    /// the stationary pointer the entry just froze them for.
    #[gpui::test]
    fn a_leave_and_re_entry_between_frames_freezes_the_last_painted_order(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);

        // The pointer enters over the panel the last frame painted A,
        // B, C on: the freeze holds that order.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.workspace_order_hover(true, cx);
                assert_eq!(ws.drawn_workspace_order(cx), vec![0, 1, 2]);
                // B finishes a reply: the fresh order turns B first, but
                // nothing has painted it — the screen still shows A, B, C.
                ws.spaces[1].last_active = 40;
                // The pointer leaves and re-enters within one update,
                // before the leave's repaint: the new freeze seeds from
                // the order the last frame painted, not the fresh one no
                // frame has shown.
                ws.workspace_order_hover(false, cx);
                ws.workspace_order_hover(true, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "a leave and re-entry between frames freezes the order on screen"
                );
            })
        });
        // The repaint draws the frozen order, and a genuine leave
        // applies the fresh one at last.
        draw(&mut cx);
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![0, 1, 2],
                    "the repaint draws the order the freeze held"
                );
                ws.workspace_order_hover(false, cx);
                assert_eq!(
                    ws.drawn_workspace_order(cx),
                    vec![1, 0, 2],
                    "leaving applies the fresh order once painted"
                );
            })
        });
    }

    /// The pointer leaving the window through the panel ends the freeze
    /// on the exit itself, and no repaint may bring it back: gpui keeps
    /// the last in-window position after the exit and re-hit-tests it at
    /// every paint, so the panel draws as hovered while the pointer is
    /// really in another window and the sidebar would never re-sort
    /// until the pointer happened to return outside the panel. The exit
    /// is remembered until a mouse move within the window says the
    /// pointer is back — and that move over the panel engages the freeze
    /// itself, because the repaints in between already told gpui the
    /// panel is hovered, so no hover arrives for the return. Real
    /// pointer events drive the sequence.
    #[gpui::test]
    fn leaving_the_window_through_the_panel_does_not_refreeze_on_repaints(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseExitEvent, MouseMoveEvent, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            // The deferred hover a paint computes runs with this.
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();

        // The pointer enters: the order freezes as drawn, and B becoming
        // the most active changes nothing under it.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[1].last_active = 40));
        assert_eq!(
            drawn(&cx),
            vec![0, 1, 2],
            "the freeze holds under the pointer"
        );

        // The pointer leaves the window through the panel: the exit
        // releases the freeze at once, so the fresh order applies.
        cx.simulate_event(MouseExitEvent {
            position: inside,
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        cx.run_until_parked();
        assert_eq!(drawn(&cx), vec![1, 0, 2], "the exit releases the freeze");

        // A background repaint — an agent finishing — hit-tests the
        // position the pointer left at, still inside the panel: the
        // panel reports itself hovered, but the pointer is really in
        // another window, so the order must not freeze behind it.
        draw(&mut cx);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 90));
        assert_eq!(
            drawn(&cx),
            vec![2, 1, 0],
            "no repaint re-freezes the order behind a pointer that left the window"
        );

        // The pointer comes back over the panel: the freeze engages again
        // — seeded from the order the last frame drew, B, A, C on screen,
        // so the change behind it waits — and the rows hold under it.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[0].last_active = 100));
        assert_eq!(
            drawn(&cx),
            vec![1, 0, 2],
            "the pointer's return freezes the rows as they are on screen"
        );
        // The pointer leaves: the fresh order applies at last.
        move_to(&mut cx, point(panel.right() + px(200.), panel.center().y));
        assert_eq!(
            drawn(&cx),
            vec![0, 2, 1],
            "leaving applies the fresh order, the newest change included"
        );
    }

    /// A menu opened from the panel occludes it, so the leave its
    /// occlusion reports is held pending; the pointer then leaves the
    /// window through the panel and the menu is dismissed there. The
    /// settle reads gpui's last in-window position — still inside the
    /// panel — so it would keep holding the freeze forever, no hover
    /// ever arriving for a pointer outside the window: it must read the
    /// remembered exit instead and apply the held leave.
    #[gpui::test]
    fn a_menu_dismissed_after_the_pointer_left_the_window_releases(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseExitEvent, MouseMoveEvent, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();

        // The pointer enters: the order freezes, and a background reply
        // would make C first.
        move_to(&mut cx, inside);
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));

        // The right-click menu opens, its occlusion reporting the pointer
        // gone — a leave held, not applied.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_owned_menu(
                    "test-freeze-menu",
                    point(px(1.), px(1.)),
                    |menu, _, _| menu,
                    window,
                    cx,
                )
            })
        });
        // The pointer leaves the window through the panel, and the menu
        // is dismissed there: the held leave applies, read against the
        // exit remembered, not the stale position inside.
        cx.simulate_event(MouseExitEvent {
            position: inside,
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        cx.run_until_parked();
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_menu(window, cx)));
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "dismissing the menu after the pointer left the window applies the held leave"
        );
    }

    /// A pointer returning to the window over the panel engages the
    /// freeze only to make up an entry a repaint reported and the
    /// handler swallowed — never from raw bounds alone: under an
    /// occluding screen (the switcher, Configuration, a dialog) or a
    /// drag, gpui never reports the panel hovered, so no hover would
    /// ever arrive to report the leave either, and a freeze engaged
    /// there would hold with nothing left to release it. The screen
    /// closing with the pointer elsewhere leaves the order free.
    #[gpui::test]
    fn a_pointer_returning_behind_an_open_screen_never_freezes(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseExitEvent, MouseMoveEvent, point, px};

        use crate::features::palette::Category;
        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.last_active = last_active;
            space
        };
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("A", 30), space("B", 20), space("C", 10)],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let drawn = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |ws, cx| ws.drawn_workspace_order(cx))
        };
        let move_to = |cx: &mut gpui_kit::VisualTestContext,
                       at: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.simulate_event(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Modifiers::default(),
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        let panel = cx
            .debug_bounds("tabs-slide-row")
            .expect("the vertical tab panel draws");
        let inside = panel.center();
        let elsewhere = point(panel.right() + px(200.), panel.center().y);

        // The pointer leaves the window through the panel: the exit is
        // remembered, and the fresh order applies.
        cx.simulate_event(MouseExitEvent {
            position: inside,
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        cx.run_until_parked();
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[2].last_active = 40));
        assert_eq!(
            drawn(&cx),
            vec![2, 0, 1],
            "the exit applies the fresh order"
        );

        // The switcher opens over the panel — an occluder gpui's own
        // hover knows — and the pointer returns over the panel behind
        // it, then moves off the panel; the switcher closes there.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        move_to(&mut cx, inside);
        move_to(&mut cx, elsewhere);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_overlay(window, cx)));
        draw(&mut cx);

        // A reply finishing elsewhere moves the rows: no freeze holds,
        // although no hover ever reported the panel while the screen was
        // open — one engaged on the return would have had nothing left
        // to release it.
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.spaces[0].last_active = 90));
        assert_eq!(
            drawn(&cx),
            vec![0, 2, 1],
            "a pointer returning behind an open screen freezes nothing"
        );
    }

    /// Deleting the workspace shown behind an open switcher (the CLI's
    /// `remove --force`, or its last tab exiting under "Close the
    /// workspace") switches to another one, which takes the keyboard
    /// for its pane: the switcher would still draw open with the right
    /// highlight, but Enter and typing reached the pane under it. The
    /// switcher takes its keyboard back after the deletion, as after a
    /// creation, so the keys keep reaching its rows: Enter opens the
    /// workspace the arrows picked.
    #[gpui::test]
    fn deleting_the_current_workspace_behind_the_switcher_keeps_the_keyboard(
        cx: &mut TestAppContext,
    ) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("alpha"), space("beta"), space("gamma")],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        // The switcher opens on Workspaces; the arrows pick beta.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        // Alpha, the workspace shown, is removed behind the switcher:
        // the deletion switches to another workspace, which takes the
        // keyboard for its pane.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx)));
        draw(&mut cx);
        // Enter opens the workspace the arrows picked, beta: the
        // keyboard stayed with the switcher through the deletion.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.overlay.is_none(), "Enter closed the switcher");
            assert_eq!(
                ws.spaces[ws.current].name, "beta",
                "Enter opens the workspace the arrows picked, not the pane under the switcher"
            );
        });
    }

    /// A workspace created behind the switcher (the CLI's `gsd workspace
    /// create`) while one of its rows is being renamed inline takes the
    /// keyboard for the new workspace's pane; giving it back must restore
    /// the rename field the typing was in, not the search field: the
    /// typing keeps naming the workspace the pencil clicked, and Enter
    /// commits it — the typing and Enter go through the real keyboard.
    #[gpui::test]
    fn a_workspace_created_behind_an_inline_rename_keeps_the_typing_in_the_field(
        cx: &mut TestAppContext,
    ) {
        use crate::features::palette::Category;

        use super::super::render::tests::drawn_workspaces;
        let space = |name: &str| Space::new(name.into(), std::env::temp_dir());
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![space("alpha"), space("beta"), space("gamma")],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        // The switcher opens on Workspaces and beta's pencil starts its
        // inline rename, the field holding the keyboard.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        let view = cx.update(|_, cx| match &ws.read(cx).overlay {
            Some((Overlay::Palette(view), _)) => view.clone(),
            _ => panic!("the switcher is open"),
        });
        let beta = ws.read_with(&cx, |ws, _| ws.spaces[1].id);
        view.update_in(&mut cx, |view, window, cx| {
            view.start_rename(beta, window, cx)
        });
        draw(&mut cx);
        // `gsd workspace create delta` runs behind the rename.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.create_workspace(Some("delta".into()), std::env::temp_dir(), window, cx)
            })
        });
        draw(&mut cx);
        // The typing keeps naming beta, and Enter commits it.
        cx.simulate_input("x");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.spaces[1].name, "x",
                "the typing stayed in the rename field, not the search"
            );
            assert!(
                ws.overlay.is_some(),
                "the switcher stays open through its own rename"
            );
        });
    }

    /// A workspace drag carries the workspace it started with, whatever
    /// changed behind it: a workspace removed while the drag runs (the
    /// CLI's `remove --force`) compacts the saved list, so the index the
    /// drag began with can belong to another workspace by the drop —
    /// moving that one instead and persisting the wrong order as Manual.
    /// The drop resolves the dragged workspace against the live list and
    /// moves it. Real pointer events drive the drag.
    #[gpui::test]
    fn a_drag_after_a_deletion_behind_it_moves_the_workspace_it_started_with(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Modifiers, MouseButton, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        if crate::features::workspace::isolate_test_homes(
            "features::workspace::spaces::tests::a_drag_after_a_deletion_behind_it_moves_the_workspace_it_started_with",
        ) {
            return;
        }
        let space = |name: &str, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.opened = opened;
            space
        };
        // Saved A, B, C, D; Recently opened draws D, C, B, A.
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![
                space("A", 100),
                space("B", 200),
                space("C", 300),
                space("D", 400),
            ],
            1,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // B's row, saved index 1, is dragged: the press, the move past
        // gpui's drag threshold.
        let b = cx
            .debug_bounds("accordion-space-1")
            .expect("B's row draws")
            .center();
        cx.simulate_mouse_down(b, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(b.x, b.y + px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        // Behind the drag, A is removed: the saved list becomes B, C, D
        // and the sidebar redraws D, C, B under the drag's freeze.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx)));
        draw(&mut cx);
        // The drop lands on D's row, the first one drawn.
        let d = cx
            .debug_bounds("accordion-space-2")
            .expect("D's row draws after the deletion")
            .center();
        cx.simulate_mouse_move(d, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(d, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            let names: Vec<&str> = ws.spaces.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(
                names,
                ["B", "D", "C"],
                "the drop moved the workspace it dragged, not the one that took its stale index"
            );
            assert_eq!(
                ws.spaces[ws.current].name, "B",
                "the shown workspace followed its workspace"
            );
        });
    }

    /// The dragged workspace itself may be the one removed behind the
    /// drag: the drop cancels instead of moving whatever its stale index
    /// points at now — nothing moves, and the sorted order stays, a
    /// cancelled drop never switching the setting back to Manual.
    #[gpui::test]
    fn a_drop_of_a_workspace_deleted_behind_the_drag_cancels(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseButton, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        if crate::features::workspace::isolate_test_homes(
            "features::workspace::spaces::tests::a_drop_of_a_workspace_deleted_behind_the_drag_cancels",
        ) {
            return;
        }
        let space = |name: &str, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.opened = opened;
            space
        };
        // Saved A, B, C, D; Recently opened draws D, C, B, A.
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![
                space("A", 100),
                space("B", 200),
                space("C", 300),
                space("D", 400),
            ],
            0,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // B's row, saved index 1, is dragged.
        let b = cx
            .debug_bounds("accordion-space-1")
            .expect("B's row draws")
            .center();
        cx.simulate_mouse_down(b, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(b.x, b.y + px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        // Behind the drag, B itself is removed: the saved list becomes
        // A, C, D and the sidebar redraws D, C, A.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.delete_workspace(1, window, cx)));
        draw(&mut cx);
        // The drop lands on D's row: the dragged workspace is gone, so
        // the drop cancels.
        let d = cx
            .debug_bounds("accordion-space-2")
            .expect("D's row draws after the deletion")
            .center();
        cx.simulate_mouse_move(d, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(d, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            let names: Vec<&str> = ws.spaces.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(
                names,
                ["A", "C", "D"],
                "the drop of a deleted workspace moves nothing"
            );
            assert_eq!(
                workspace_order::choice(cx),
                WorkspaceOrder::Opened,
                "a cancelled drop keeps the sorted order"
            );
        });
    }

    /// The drop target resolves by its id too, not by the index its row
    /// was rendered with: a workspace removed behind the drag (the CLI)
    /// compacts the live indices, and without a repaint since, the
    /// index the target row captured still names the old list — the
    /// drop would move onto whatever workspace took that index now.
    /// Both ids resolve against the live list at the drop, and the
    /// release lands on the rows the last frame painted, no redraw in
    /// between.
    #[gpui::test]
    fn a_drop_after_a_deletion_behind_the_drag_without_a_redraw_targets_by_id(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{InputEvent as _, Modifiers, MouseButton, point, px};

        use crate::features::workspaces::TabLayout;
        use gentle_core::workspaces::WorkspaceOrder;

        use super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_order;
        if crate::features::workspace::isolate_test_homes(
            "features::workspace::spaces::tests::a_drop_after_a_deletion_behind_the_drag_without_a_redraw_targets_by_id",
        ) {
            return;
        }
        let space = |name: &str, opened: u64| {
            let mut space = Space::new(name.into(), std::env::temp_dir());
            space.opened = opened;
            space
        };
        // Saved A, B, C, D; Recently opened draws D, C, B, A.
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Opened)));
        let (ws, mut cx) = drawn_workspaces(
            cx,
            vec![
                space("A", 100),
                space("B", 200),
                space("C", 300),
                space("D", 400),
            ],
            3,
            1000.,
            1.,
        );
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // D's row, saved index 3, is dragged: the press, the move past
        // gpui's drag threshold. B's row as this frame painted it is the
        // drop target.
        let d = cx
            .debug_bounds("accordion-space-3")
            .expect("D's row draws")
            .center();
        let b = cx
            .debug_bounds("accordion-space-1")
            .expect("B's row draws")
            .center();
        cx.simulate_mouse_down(d, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(d.x, d.y + px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        // Behind the drag, A is removed — and the release lands before
        // any repaint can hand the rows their new indices: the deletion
        // and the drop in one update, so the live indices compact to
        // B 0, C 1, D 2 while the painted rows (and the indices their
        // handlers captured) still name A, B, C, D.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.delete_workspace(0, window, cx));
            window.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position: b,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui_kit::MouseUpEvent {
                    position: b,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
        });
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            let names: Vec<&str> = ws.spaces.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(
                names,
                ["C", "B", "D"],
                "the drop moved D before B, the row it was released on — not before C, which took B's stale rendered index"
            );
            assert_eq!(
                ws.spaces[ws.current].name, "D",
                "the shown workspace followed its workspace"
            );
            assert_eq!(
                workspace_order::choice(cx),
                WorkspaceOrder::Manual,
                "the move switched the setting back to Manual"
            );
        });
    }
}
