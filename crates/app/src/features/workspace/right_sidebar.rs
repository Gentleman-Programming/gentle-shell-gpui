//! Workspace tools share the existing sidebar slot and its resize/slide state.

use super::*;
use crate::shared::language;
use gpui_kit::component::button::ButtonVariants as _;

pub(super) const ACTIVITY_BAR_WIDTH: f32 = 42.;

#[derive(Clone, Copy)]
struct ShortcutDrag(LayoutTool);

impl Workspace {
    /// Whether the Projects pane is the right tool on screen: the dock
    /// says so and no pane that overrides the dock is on. Whether the pane
    /// is built yet doesn't matter (it is built after the Files tree learns
    /// whether it is visible).
    pub(super) fn projects_docked(&self) -> bool {
        !self.sidebar_memory_active
            && !self.sidebar_history_active
            && !self.sidebar_agents_active
            && self.layout_profiles.current().dock == LayoutTool::Projects
    }

    pub(super) fn active_right_tool(&self, cx: &App) -> LayoutTool {
        if self.sidebar_history_active {
            LayoutTool::History
        } else if self.sidebar_memory_active {
            LayoutTool::Engram
        } else if self.sidebar_agents_active {
            LayoutTool::Agents
        } else if self.projects_docked() {
            LayoutTool::Projects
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
                .map(|(_, view)| view.clone().into())
        } else if self.sidebar_memory_active {
            self.sidebar_memory
                .as_ref()
                .map(|(view, ..)| view.clone().into())
        } else if self.sidebar_agents_active {
            self.sidebar_agents
                .as_ref()
                .map(|(view, ..)| view.clone().into())
        } else if self.projects_docked() {
            self.sidebar_projects
                .as_ref()
                .map(|(view, ..)| view.clone().into())
        } else {
            self.sidebar.clone().map(Into::into)
        }
    }

    /// Build the Projects pane for the shown workspace's root and dock it
    /// ([`Self::mount_projects`]). Its list lives in that folder
    /// (`.project-tasks/project-tasks.db`); a workspace whose tab works on
    /// another machine gets the unavailable pane, since its files are there.
    pub(super) fn ensure_sidebar_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_projects.is_some() {
            return;
        }
        // Only the open workspace's root: with none (no workspace at all),
        // `None` and the unavailable pane, never the folder the app was
        // launched from.
        let root = self
            .focused_machine(cx)
            .is_none()
            .then(|| self.space().map(|space| space.root.clone()))
            .flatten();
        let view = cx.new(|cx| ProjectsView::new(root, cx));
        self.mount_projects(view, window, cx);
    }

    /// Dock the Projects pane `view`, wired to the workspace as
    /// [`Self::ensure_sidebar_projects`] mounts it: "Open folder" shows the
    /// workspace of that folder ([`Self::show_folder`]), an image asked from
    /// file a note asks for opens in a file pane ([`Self::notes_file_path`]) and a note's
    /// dialog becomes the workspace's modal ([`Self::show_project_notes`]).
    /// The pane keeps the files of the workspace on screen: it is re-rooted
    /// on every root change (`WorkspaceEvent::RootChanged`).
    pub(super) fn mount_projects(
        &mut self,
        view: Entity<ProjectsView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = view.clone();
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &ProjectsEvent, window, cx| match event {
                ProjectsEvent::OpenFolder(folder) => {
                    this.show_folder(folder.clone(), window, cx);
                }
                // The image and file panes show files: the note's image or
                // attached file becomes one.
                ProjectsEvent::OpenImage(bytes) => this.open_note_file(
                    "note.png".into(),
                    bytes.clone(),
                    "projects.notes.image_open_failed",
                    window,
                    cx,
                ),
                ProjectsEvent::OpenFile { name, bytes } => this.open_note_file(
                    name.clone(),
                    bytes.clone(),
                    "projects.notes.file_open_failed",
                    window,
                    cx,
                ),
                // A database of another folder, recorded for this workspace: the user
                // closes it or opens another; it stays until one of them.
                ProjectsEvent::AnotherDatabase(path) => {
                    let (close, open) = (
                        language::text(cx, "projects.another_database.close_current"),
                        language::text(cx, "projects.another_database.open_new"),
                    );
                    let message = language::text(cx, "projects.another_database.message")
                        .replace("{path}", &path.display().to_string());
                    let title = language::text(cx, "projects.another_database.title");
                    let note = Notification::warning(message)
                        .title(title)
                        .autohide(false)
                        .action({
                            let pane = pane.clone();
                            move |_, _, cx| {
                                let pane = pane.clone();
                                gpui_kit::component::button::Button::new("projects-close-database")
                                    .label(close.clone())
                                    .on_click(cx.listener(move |note, _, window, cx| {
                                        pane.update(cx, |pane, cx| pane.close_database(cx));
                                        note.dismiss(window, cx);
                                    }))
                            }
                        })
                        .action({
                            let pane = pane.clone();
                            move |_, _, cx| {
                                let pane = pane.clone();
                                gpui_kit::component::button::Button::new("projects-open-database")
                                    .primary()
                                    .label(open.clone())
                                    .on_click(cx.listener(move |note, _, window, cx| {
                                        pane.update(cx, |pane, cx| pane.open_db(window, cx));
                                        note.dismiss(window, cx);
                                    }))
                            }
                        });
                    window.push_notification(note, cx);
                }
                ProjectsEvent::Notes { id, view } => {
                    this.show_project_notes(*id, view.clone(), &pane, window, cx)
                }
            },
        );
        // Replaced (and so dropped) with the pane, so re-rooting doesn't
        // pile up subscriptions.
        let rooted = cx.subscribe_self(|this, event: &WorkspaceEvent, cx| {
            if let WorkspaceEvent::RootChanged(root) = event {
                this.reroot_projects(root, cx);
            }
        });
        self.sidebar_projects = Some((view, subscription, rooted));
    }

    /// Point the docked Projects pane at the files of the workspace now
    /// shown, rooted at `root`: nothing while its root is already that one,
    /// and no workspace (`None`) for one whose tab works on another machine:
    /// the unavailable pane, since its files are there.
    fn reroot_projects(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some((pane, _, _)) = &self.sidebar_projects else {
            return;
        };
        let root = self
            .focused_machine(cx)
            .is_none()
            .then(|| root.to_path_buf());
        if pane.read(cx).root() == root.as_deref() {
            return;
        }
        pane.update(cx, |pane, cx| pane.reroot(root, cx));
    }

    /// The Notes dialog `view` of the node `id` of the Projects pane `pane`,
    /// as a modal over the window (Esc and `Cancel` close it, `Save` stores the
    /// note through the pane, then closes it).
    fn show_project_notes(
        &mut self,
        id: i64,
        view: Entity<NotesDialog>,
        pane: &Entity<ProjectsView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = pane.clone();
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &NotesDialogEvent, window, cx| match event {
                // A failed save says why and keeps the dialog open.
                NotesDialogEvent::Save {
                    text,
                    images,
                    files,
                } => {
                    let saved = pane.update(cx, |pane, cx| {
                        pane.save_notes(id, text.clone(), images.clone(), files.clone(), window, cx)
                    });
                    if saved {
                        this.close_overlay(window, cx);
                    }
                }
                NotesDialogEvent::Cancel => this.close_overlay(window, cx),
                // As if the pane asked while it hosted the dialog itself.
                NotesDialogEvent::OpenImage(bytes) => {
                    pane.update(cx, |_, cx| cx.emit(ProjectsEvent::OpenImage(bytes.clone())));
                }
                // The file pane opens it, as the Files panel opens a clicked name.
                NotesDialogEvent::OpenFile { name, bytes } => pane.update(cx, |_, cx| {
                    cx.emit(ProjectsEvent::OpenFile {
                        name: name.clone(),
                        bytes: bytes.clone(),
                    })
                }),
            },
        );
        self.show_overlay(Overlay::ProjectNotes(view), subscription, window, cx);
    }

    /// `bytes` from a note written as the file `name` and shown in a file
    /// pane ([`Self::open_file`], the Files panel's path); `failed_key` is
    /// the notice when the file can't be written.
    fn open_note_file(
        &mut self,
        name: String,
        bytes: Vec<u8>,
        failed_key: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match Self::notes_file_path(name, bytes) {
            Ok(path) => self.open_file(path, window, cx),
            Err(error) => {
                let reason = language::text(cx, failed_key).replace("{}", &error.to_string());
                window.push_notification(Notification::error(reason), cx);
            }
        }
    }

    /// `bytes` from a note as a file a pane can show: under the OS temp
    /// directory, in a new folder per file (a pane keeps its file) so two
    /// files never share a name, named after `name` (its file name only).
    /// On Unix the folders and the file are this user's alone ([`Self::private_folder`]).
    fn notes_file_path(name: String, bytes: Vec<u8>) -> std::io::Result<PathBuf> {
        let dir =
            std::env::temp_dir().join(format!("gentle-shell-note-files-{}", std::process::id()));
        Self::private_folder(&dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos();
        let name = std::path::Path::new(&name)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "note.txt".to_string());
        // The per-file folder is new too, not only `dir`.
        let folder = dir.join(format!("{stamp}"));
        Self::private_folder(&folder)?;
        let path = folder.join(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        std::io::Write::write_all(&mut options.open(&path)?, &bytes)?;
        Ok(path)
    }

    /// The folder `dir`, made if missing, for this user alone: on Unix mode
    /// `0700`, and a folder already there is refused unless it is this
    /// user's and no one else can write into it (its name is a guessable
    /// one, so another account could have made it first).
    fn private_folder(dir: &std::path::Path) -> std::io::Result<()> {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        match builder.create(dir) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let folder = std::fs::symlink_metadata(dir)?;
            if !folder.is_dir()
                || folder.uid() != unsafe { libc::getuid() }
                || folder.mode() & 0o022 != 0
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "it is not a folder only this user can write to",
                ));
            }
        }
        Ok(())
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

    /// Take the docked history down, remembering its scope and graph mode.
    pub(super) fn drop_sidebar_history(&mut self, cx: &App) {
        if let Some((_, history)) = self.sidebar_history.take() {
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
        if let Some((path, view)) = &self.sidebar_history
            && *path == cwd
        {
            view.update(cx, |view, cx| view.set_integrated_git(integrated, cx));
            return;
        }
        self.drop_sidebar_history(cx);
        let remembered = self.history_choices.clone();
        let view = cx.new(|cx| {
            let mut view = crate::features::history::HistoryView::new_docked(
                cwd.clone(),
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
        self.sidebar_history = Some((cwd, view));
    }

    /// Changes or Branches ran a Git action in the work tree at `toplevel`
    /// (here or on another machine): the docked history reads it again when
    /// it shows that repository, shown or not.
    pub fn reload_docked_history(
        &mut self,
        toplevel: &crate::features::git::Folder,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, history)) = &self.sidebar_history {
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
        // Projects keeps the files of the workspace on screen: a tab of
        // another machine makes them unavailable and one of this computer's
        // brings them back; a tab change alone emits no root change, so the
        // machine the shown tab works on is what is watched.
        let elsewhere = self.focused_machine(cx).is_some();
        let changed = self.sidebar_projects.as_ref().is_some_and(|(pane, ..)| {
            pane.update(cx, |pane, _| pane.on_another_machine(elsewhere))
        });
        if changed {
            // The Notes dialog saves into the database the pane held when it
            // opened; a tab of another machine takes that database away.
            if matches!(self.overlay, Some((Overlay::ProjectNotes(_), _))) {
                self.close_overlay(window, cx);
            }
            if let Some(space) = self.space() {
                self.reroot_projects(&space.root.clone(), cx);
            }
        }
        let Some((shown, history)) = self.sidebar_history.clone() else {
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
        } else if tool == LayoutTool::Projects {
            self.ensure_sidebar_projects(window, cx);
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
        if let Some((_, view)) = &self.sidebar_history {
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
            } else if p.dock == LayoutTool::Projects {
                self.ensure_sidebar_projects(window, cx);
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
                if let Some((_, view)) = &ws.sidebar_history {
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

    fn switch_to(workspace: &Entity<Workspace>, index: usize, cx: &mut VisualTestContext) {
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

            switch_to(&workspace, 1, &mut cx);
            assert_eq!(docked(&workspace, &mut cx), ["other first"]);
            switch_to(&workspace, 0, &mut cx);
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
            switch_to(&workspace, index, &mut cx);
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

#[cfg(test)]
mod projects_dock_tests {
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use gpui_kit::{Entity, Pixels, VisualTestContext, px};

    use super::super::{
        FocusFiles, FocusProjects, Invisible, LayoutTool, Overlay, Space, Workspace,
        render::tests::drawn_workspaces, tab_panel::tests::space_with,
    };
    use crate::features::projects::notes_dialog::NotesDialog;
    use crate::features::projects::{ProjectsEvent, ProjectsView, Store};
    use crate::shared::pane::{PaneFactories, PaneKind};

    /// Projects takes the right dock like the other docked tools, and its
    /// "Open folder" shows the workspace of that folder, created when
    /// there's none (`show_folder`).
    #[gpui_kit::test]
    fn projects_docks_and_opens_its_folder_as_a_workspace(cx: &mut TestAppContext) {
        let folder =
            std::env::temp_dir().join(format!("gentle-projects-dock-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_right_tool(LayoutTool::Projects, window, cx);
                assert_eq!(ws.active_right_tool(cx), LayoutTool::Projects);
                assert!(ws.right_sidebar_view().is_some());
                assert!(!ws.files_sidebar_visible());
                assert_ne!(ws.root(), folder, "shown before: another workspace");
                let view = ws
                    .sidebar_projects
                    .as_ref()
                    .map(|(view, ..)| view.clone())
                    .unwrap();
                view.update(cx, |_, cx| {
                    cx.emit(ProjectsEvent::OpenFolder(folder.clone()))
                });
            })
        });
        cx.run_until_parked();
        assert_eq!(
            workspace.read_with(&cx, |ws, _| ws.root()),
            crate::features::workspaces::root_key(folder.clone())
        );
        assert_eq!(
            workspace.read_with(&cx, |ws, _| ws.spaces.len()),
            2,
            "the folder got its own workspace"
        );
        assert_eq!(
            workspace.read_with(&cx, |ws, cx| ws.active_right_tool(cx)),
            LayoutTool::Projects
        );
        std::fs::remove_dir_all(&folder).ok();
    }

    /// A workspace root under the OS temp directory whose own database
    /// holds one main task, `name`.
    fn rooted(name: &str) -> PathBuf {
        let root = scratch(&format!("docked-{name}"));
        let local = root
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        Store::open(local).unwrap().add_project(name, None).unwrap();
        root
    }

    /// The docked pane's main tasks.
    fn list_at(pane: &Entity<ProjectsView>, cx: &mut VisualTestContext) -> Vec<String> {
        pane.read_with(cx, |pane, _| pane.listed_projects())
    }

    /// The docked pane, once docked.
    fn docked_pane(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Entity<ProjectsView> {
        workspace
            .read_with(cx, |ws, _| {
                ws.sidebar_projects.as_ref().map(|(view, ..)| view.clone())
            })
            .unwrap_or_else(|| panic!("the Projects pane is docked"))
    }

    /// The pane follows the shown workspace: after a switch, a re-root and
    /// "Open folder", the dock shows the list of the root on screen (S1).
    #[gpui_kit::test]
    fn the_docked_pane_follows_the_shown_workspace(cx: &mut TestAppContext) {
        let alpha = rooted("Alpha");
        let beta = rooted("Beta");
        let spaces = vec![
            super::super::Space::new("a".into(), alpha.clone()),
            super::super::Space::new("b".into(), beta.clone()),
        ];
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1280., 1.);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_right_tool(LayoutTool::Projects, window, cx)
            })
        });
        cx.run_until_parked();
        let pane = docked_pane(&workspace, &mut cx);
        assert_eq!(list_at(&pane, &mut cx), ["Alpha"]);

        // A switch to the other workspace.
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.switch_workspace(1, window, cx)));
        cx.run_until_parked();
        assert_eq!(list_at(&pane, &mut cx), ["Beta"], "after a switch");

        // The shown workspace points at another folder.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.set_root(alpha.clone(), window, cx))
        });
        cx.run_until_parked();
        assert_eq!(list_at(&pane, &mut cx), ["Alpha"], "after set_root");

        // "Open folder" on a folder without a workspace shows it as a new one.
        cx.update(|_, cx| {
            pane.update(cx, |_, cx| cx.emit(ProjectsEvent::OpenFolder(beta.clone())))
        });
        cx.run_until_parked();
        assert_eq!(
            workspace.read_with(&cx, |ws, _| ws.root()),
            crate::features::workspaces::root_key(beta.clone())
        );
        assert_eq!(list_at(&pane, &mut cx), ["Beta"], "after Open folder");
        for dir in [alpha, beta] {
            std::fs::remove_dir_all(dir).ok();
        }
    }

    /// An image a note asks for opens as a file in the image pane: its bytes
    /// written under the OS temp directory and shown by that path.
    #[gpui_kit::test]
    fn an_image_from_a_note_opens_as_a_file_pane(cx: &mut TestAppContext) {
        // The note-file folder is shared: one test changes its permissions
        // and removes it, so this one waits for its turn.
        let _folder = NOTE_FOLDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                // A stand-in file pane, as the pane tests install.
                let factories = PaneFactories::get(cx);
                cx.set_global(PaneFactories {
                    file: Some(Rc::new(|_, _, cx| crate::shared::pane::PaneItem {
                        kind: PaneKind::File,
                        view: cx.new(|_| Invisible).into(),
                        focus: cx.focus_handle(),
                        title: Rc::new(|_| "note.png".into()),
                        unsaved: Some(Rc::new(|_| false)),
                    })),
                    ..factories
                });
                ws.select_right_tool(LayoutTool::Projects, window, cx);
                let view = ws
                    .sidebar_projects
                    .as_ref()
                    .map(|(view, ..)| view.clone())
                    .unwrap();
                view.update(cx, |_, cx| cx.emit(ProjectsEvent::OpenImage(PNG.to_vec())));
            })
        });
        cx.run_until_parked();
        let shown = workspace.read_with(&cx, |ws, _| {
            ws.panes
                .values()
                .filter(|pane| pane.item.kind == PaneKind::File)
                .filter_map(|pane| pane.path.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(shown.len(), 1, "one file pane shows the image");
        assert_eq!(
            shown[0].extension().and_then(|ext| ext.to_str()),
            Some("png")
        );
        assert_eq!(std::fs::read(&shown[0]).unwrap(), PNG);
        std::fs::remove_file(&shown[0]).ok();
    }

    /// A file attached to a note opens as a file pane too, under its own
    /// name, with its text.
    #[gpui_kit::test]
    fn a_file_from_a_note_opens_as_a_file_pane(cx: &mut TestAppContext) {
        // The note-file folder is shared: one test changes its permissions
        // and removes it, so this one waits for its turn.
        let _folder = NOTE_FOLDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const TEXT: &[u8] = b"one\ntwo\n";
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let factories = PaneFactories::get(cx);
                cx.set_global(PaneFactories {
                    file: Some(Rc::new(|_, _, cx| crate::shared::pane::PaneItem {
                        kind: PaneKind::File,
                        view: cx.new(|_| Invisible).into(),
                        focus: cx.focus_handle(),
                        title: Rc::new(|_| "steps.md".into()),
                        unsaved: Some(Rc::new(|_| false)),
                    })),
                    ..factories
                });
                ws.select_right_tool(LayoutTool::Projects, window, cx);
                let view = ws
                    .sidebar_projects
                    .as_ref()
                    .map(|(view, ..)| view.clone())
                    .unwrap();
                view.update(cx, |_, cx| {
                    cx.emit(ProjectsEvent::OpenFile {
                        name: "../notes/steps.md".to_string(),
                        bytes: TEXT.to_vec(),
                    })
                });
            })
        });
        cx.run_until_parked();
        let shown = workspace.read_with(&cx, |ws, _| {
            ws.panes
                .values()
                .filter(|pane| pane.item.kind == PaneKind::File)
                .filter_map(|pane| pane.path.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(shown.len(), 1, "one file pane shows the file");
        assert_eq!(
            shown[0].file_name().and_then(|name| name.to_str()),
            Some("steps.md"),
            "under its own name, never the folder it was named with: {}",
            shown[0].display()
        );
        assert_eq!(std::fs::read(&shown[0]).unwrap(), TEXT);
        std::fs::remove_file(&shown[0]).ok();
    }

    /// The file written for a pane exists at the path handed to it, under
    /// the note file's own name; two files of one name never share a path.
    #[test]
    fn a_note_file_is_written_and_readable_under_its_own_name() {
        let _folder = NOTE_FOLDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path =
            Workspace::notes_file_path("notes/steps.md".to_string(), b"one".to_vec()).unwrap();
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("steps.md")
        );
        assert!(
            path.is_file(),
            "{} exists before any pane opens it",
            path.display()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        std::fs::remove_file(&path).ok();
        let again = Workspace::notes_file_path("steps.md".to_string(), b"two".to_vec()).unwrap();
        assert_ne!(again, path, "a new file per call");
        assert_eq!(std::fs::read(&again).unwrap(), b"two");
        std::fs::remove_file(&again).ok();
    }

    // ── The Notes dialog, a modal over the window ──────────────────────────

    /// `selector`'s bounds once the window is drawn.
    fn drawn(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds(selector)
    }

    /// Click what is drawn as `selector`.
    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let Some(at) = drawn(cx, selector) else {
            panic!("nothing is drawn as {selector}");
        };
        cx.simulate_click(at.center(), gpui_kit::Modifiers::default());
        cx.run_until_parked();
    }

    /// A fresh directory under the OS temp directory for a test's store.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gentle-notes-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A workspace 1280 px wide with the Projects tool docked over a store in
    /// `dir`, `Alpha` expanded down to `API`; the store is opened again to
    /// read what was saved.
    struct NotesWorkspace {
        store: Store,
        workspace: Entity<Workspace>,
        backend: i64,
    }

    fn notes_workspace(cx: &mut TestAppContext, dir: &Path) -> (NotesWorkspace, VisualTestContext) {
        let db = dir.join("projects.db");
        let store = Store::open(db.clone()).unwrap();
        let alpha = store.add_project("Alpha", None).unwrap();
        let backend = store.add_node(alpha, "Backend").unwrap();
        store.add_node(backend, "API").unwrap();
        store.add_project("Beta", None).unwrap();
        let pane = cx.update(|cx| cx.new(|cx| ProjectsView::with_store(Some(store), cx)));
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.mount_projects(pane.clone(), window, cx);
                ws.select_right_tool(LayoutTool::Projects, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            pane.update(cx, |pane, cx| {
                pane.toggle(alpha, cx);
                pane.toggle(backend, cx);
            })
        });
        let fixture = NotesWorkspace {
            store: Store::open(db).unwrap(),
            workspace,
            backend,
        };
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        (fixture, cx)
    }

    /// Press the notes chip of the node `id`, once the dock has stopped
    /// moving: the dialog opens over the window. The chip's bounds.
    fn open_notes(id: i64, cx: &mut VisualTestContext) -> gpui_kit::Bounds<Pixels> {
        let selector: &'static str =
            Box::leak(format!("projects-notes-chip-{id}").into_boxed_str());
        let chip = settled(cx, selector)
            .unwrap_or_else(|last| panic!("the chip isn't drawn still: {last:?}"));
        click(cx, selector);
        chip
    }

    /// `selector`'s bounds once it has stopped moving: the dock slides in
    /// when first shown, so the frame is redrawn as time passes until two
    /// draws in a row place it at the same spot. `Err`: what was last drawn.
    fn settled(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> Result<gpui_kit::Bounds<Pixels>, Option<gpui_kit::Bounds<Pixels>>> {
        let mut last = None;
        let mut still = 0;
        for _ in 0..120 {
            let bounds = drawn(cx, selector);
            still = if bounds.is_some() && bounds == last {
                still + 1
            } else {
                0
            };
            last = bounds;
            if still >= 3 {
                return Ok(last.unwrap());
            }
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(50));
            cx.run_until_parked();
        }
        Err(last)
    }

    /// Whether the workspace shows the Notes dialog.
    fn notes_open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        workspace.read_with(cx, |ws, _| {
            matches!(ws.overlay, Some((Overlay::ProjectNotes(_), _)))
        })
    }

    /// The dialog the workspace shows, and its pane.
    fn open_dialog(
        fixture: &NotesWorkspace,
        cx: &mut VisualTestContext,
    ) -> (Entity<NotesDialog>, Entity<ProjectsView>) {
        let (dialog, pane) = fixture.workspace.read_with(cx, |ws, _| {
            let dialog = match &ws.overlay {
                Some((Overlay::ProjectNotes(view), _)) => view.clone(),
                _ => panic!("the Notes dialog is the overlay"),
            };
            let pane = ws.sidebar_projects.as_ref().map(|(view, ..)| view.clone());
            (dialog, pane)
        });
        (dialog, pane.expect("the Projects pane is docked"))
    }

    /// The grip dragged by the mouse in the workspace's modal: the panel
    /// grows by the drag, as the dialog does on its own.
    #[gpui_kit::test]
    fn dragging_the_dialog_s_resize_grip_in_the_workspace_resizes_it(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseButton, point, px};
        let dir = crate::TestDir::new();
        let (fixture, mut cx) = notes_workspace(cx, &dir.0);
        open_notes(fixture.backend, &mut cx);
        let before = settled(&mut cx, "projects-notes-panel")
            .unwrap_or_else(|last| panic!("the panel isn't drawn still: {last:?}"));
        let grip = drawn(&mut cx, "projects-notes-resize-bottom-right").expect("the grip is drawn");
        let press = grip.center();
        let moved = press + point(px(60.), px(40.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            press + point(px(4.), px(4.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let after = drawn(&mut cx, "projects-notes-panel").unwrap();
        // Scaled window: the drag is rounded to the device pixel grid.
        let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(2.);
        assert!(
            near(after.size.width - before.size.width, px(60.)),
            "grows across: {:?}",
            after.size.width - before.size.width
        );
        assert!(
            near(after.size.height - before.size.height, px(40.)),
            "grows down: {:?}",
            after.size.height - before.size.height
        );
        // Its top-left corner stays: a corner grip grows away from it.
        assert!(
            near(after.origin.x, before.origin.x) && near(after.origin.y, before.origin.y),
            "{} -> {before:?}",
            after.origin
        );
    }

    /// Opening again after a move and a resize shows the dialog at its
    /// default size and place: nothing of a dialog is kept (S18).
    #[gpui_kit::test]
    fn a_reopened_dialog_opens_at_the_default_size_and_place(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseButton, point, px};
        let dir = crate::TestDir::new();
        let (fixture, mut cx) = notes_workspace(cx, &dir.0);
        open_notes(fixture.backend, &mut cx);
        let first = settled(&mut cx, "projects-notes-panel")
            .unwrap_or_else(|last| panic!("the panel isn't drawn still: {last:?}"));
        // Moved by its title bar.
        let title = drawn(&mut cx, "projects-notes-title").unwrap();
        let press = title.center();
        let moved = press + point(px(50.), px(30.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            press + point(px(5.), px(5.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        // Then grown from its bottom-right corner.
        let grip = drawn(&mut cx, "projects-notes-resize-bottom-right").unwrap();
        let press = grip.center();
        let grown = press + point(px(80.), px(60.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            press + point(px(5.), px(5.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(grown, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(grown, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let changed = drawn(&mut cx, "projects-notes-panel").unwrap();
        assert_ne!(changed.origin, first.origin, "it was moved");
        assert!(changed.size.width > first.size.width, "it was resized");
        // Closed, then opened again.
        click(&mut cx, "projects-notes-cancel");
        assert!(!notes_open(&fixture.workspace, &mut cx));
        open_notes(fixture.backend, &mut cx);
        let again = settled(&mut cx, "projects-notes-panel")
            .unwrap_or_else(|last| panic!("the panel isn't drawn still: {last:?}"));
        assert_eq!(again, first, "as it first opened, not as it was left");
    }

    /// Without an open workspace the pane has no root: it shows the
    /// unavailable pane instead of keeping its list in the folder the app
    /// was launched from.
    #[gpui_kit::test]
    fn without_a_workspace_the_pane_has_no_root(cx: &mut TestAppContext) {
        let (workspace, mut cx) = drawn_workspaces(cx, Vec::new(), 0, 1280., 1.);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_right_tool(LayoutTool::Projects, window, cx);
                ws.ensure_sidebar_projects(window, cx);
            })
        });
        let root = workspace.read_with(&cx, |ws, _| {
            let pane = ws.sidebar_projects.as_ref().expect("the pane").0.clone();
            pane.read_with(&cx, |pane, _| pane.root().map(|root| root.to_path_buf()))
        });
        assert_eq!(root, None);
    }

    /// The Projects shortcut with no workspace puts the keyboard on the
    /// unavailable pane, a drawn element: the shortcut after it still runs.
    #[gpui_kit::test]
    fn the_projects_shortcut_without_a_workspace_keeps_the_shortcuts_running(
        cx: &mut TestAppContext,
    ) {
        let (workspace, mut cx) = drawn_workspaces(cx, Vec::new(), 0, 1280., 1.);
        cx.update(|_, cx| {
            cx.bind_keys([
                gpui::KeyBinding::new("cmd-shift-j", FocusProjects, None),
                gpui::KeyBinding::new("cmd-shift-b", FocusFiles, None),
            ]);
        });
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_right_tool(LayoutTool::Projects, window, cx);
                ws.ensure_sidebar_projects(window, cx);
                ws.focus_active(window, cx);
            })
        });
        cx.run_until_parked();
        let tool =
            |cx: &mut VisualTestContext| workspace.read_with(cx, |ws, cx| ws.active_right_tool(cx));
        cx.simulate_keystrokes("cmd-shift-j");
        cx.run_until_parked();
        assert_eq!(
            tool(&mut cx),
            LayoutTool::Projects,
            "the Projects shortcut ran"
        );
        cx.simulate_keystrokes("cmd-shift-b");
        cx.run_until_parked();
        assert_eq!(
            tool(&mut cx),
            LayoutTool::Files,
            "the Files shortcut ran after it"
        );
    }

    /// The Files tree is hidden whenever the dock's tool is Projects, also
    /// before the Projects pane is built (a restored dock at startup), so it
    /// doesn't keep polling behind it.
    #[gpui_kit::test]
    fn files_are_hidden_while_the_dock_says_projects_even_unbuilt(cx: &mut TestAppContext) {
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, _| {
                ws.sidebar_projects = None;
                ws.sidebar_visible = true;
                ws.layout_profiles.current_mut().dock = LayoutTool::Projects;
                assert!(
                    !ws.files_sidebar_visible(),
                    "the dock's tool hides Files, built or not"
                );
                ws.layout_profiles.current_mut().dock = LayoutTool::Files;
                assert!(ws.files_sidebar_visible(), "Files shows again");
            })
        });
    }

    /// The Project Tasks action, dispatched on the workspace as its shortcut
    /// does, shows the tool in the dock.
    #[gpui_kit::test]
    fn the_projects_action_shows_the_tool_in_the_dock(cx: &mut TestAppContext) {
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.update(|window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            workspace.update(cx, |ws, cx| {
                ws.open_agent_tab(ws.root(), window, cx);
                ws.select_right_tool(LayoutTool::Files, window, cx);
                ws.focus_active(window, cx);
            });
        });
        cx.run_until_parked();
        cx.dispatch_action(FocusProjects);
        cx.run_until_parked();
        let tool = workspace.read_with(&cx, |ws, cx| ws.active_right_tool(cx));
        assert_eq!(tool, LayoutTool::Projects);
        cx.update(|window, cx| {
            let pane =
                workspace.read_with(cx, |ws, _| ws.sidebar_projects.as_ref().unwrap().0.clone());
            assert!(
                pane.read(cx).focus_handle().is_focused(window),
                "the tree has the keyboard"
            );
        });
    }

    /// The process folder the note-file tests share (named after this
    /// process): one at a time, since one of them removes and changes it.
    static NOTE_FOLDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A note's file is written for this user alone: its folders `0700`, the
    /// file `0600`; a process folder another account made, or one others can
    /// write into, is refused.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_notes_file_is_this_users_alone(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let _folder = NOTE_FOLDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cx.update(|_| {
            let dir = std::env::temp_dir()
                .join(format!("gentle-shell-note-files-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            let path = Workspace::notes_file_path("note.txt".into(), b"hi".to_vec()).unwrap();
            let mode = |path: &std::path::Path| {
                std::fs::symlink_metadata(path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!(mode(&dir), 0o700, "the process folder");
            assert_eq!(mode(path.parent().unwrap()), 0o700, "the file's folder");
            assert_eq!(mode(&path), 0o600, "the file");
            assert_eq!(std::fs::read(&path).unwrap(), b"hi");
            // Another account's folder, or one others can write into: refused.
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
            let refused = Workspace::notes_file_path("note.txt".into(), b"hi".to_vec());
            assert!(matches!(
                refused,
                Err(refused) if refused.kind() == std::io::ErrorKind::PermissionDenied
            ));
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Switching workspaces closes the Notes dialog: its Save holds a node of
    /// the list it was opened on, which the next workspace doesn't have.
    #[gpui_kit::test]
    fn switching_workspaces_closes_the_notes_dialog(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let (fixture, mut cx) = notes_workspace(cx, &dir.0);
        open_notes(fixture.backend, &mut cx);
        assert!(notes_open(&fixture.workspace, &mut cx));
        cx.update(|_, cx| {
            fixture.workspace.update(cx, |ws, _| {
                ws.spaces.push(Space::new(
                    "two".into(),
                    std::env::temp_dir().join("gentle-notes-switch-two"),
                ))
            })
        });
        cx.update(|window, cx| {
            fixture
                .workspace
                .update(cx, |ws, cx| ws.switch_workspace(1, window, cx))
        });
        cx.run_until_parked();
        assert!(
            !notes_open(&fixture.workspace, &mut cx),
            "the dialog doesn't outlive its workspace"
        );
    }

    /// Pointing the shown workspace at another folder closes the Notes dialog
    /// too: node ids are local to each database, so a Save through the
    /// re-rooted pane would replace another database's note under that id.
    #[gpui_kit::test]
    fn re_rooting_the_workspace_closes_the_notes_dialog(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let (fixture, mut cx) = notes_workspace(cx, &dir.0);
        // Another folder with its own database, where the id of `backend`
        // is another node's, with a note of its own.
        let other = crate::TestDir::new();
        let other_db = other
            .0
            .join(gentle_core::tasks_db_path::FOLDER)
            .join(gentle_core::tasks_db_path::LOCAL_DB);
        std::fs::create_dir_all(other_db.parent().unwrap()).unwrap();
        let store = Store::open(other_db.clone()).unwrap();
        let one = store.add_project("One", None).unwrap();
        let node = store.add_node(one, "x").unwrap();
        assert_eq!(node, fixture.backend, "the same id, another node");
        store.save_note(node, "kept", &[], &[]).unwrap();
        drop(store);

        open_notes(fixture.backend, &mut cx);
        assert!(notes_open(&fixture.workspace, &mut cx));
        cx.update(|window, cx| {
            fixture
                .workspace
                .update(cx, |ws, cx| ws.set_root(other.0.clone(), window, cx))
        });
        cx.run_until_parked();
        assert!(
            !notes_open(&fixture.workspace, &mut cx),
            "the dialog doesn't outlive the database it was opened on"
        );
        assert_eq!(
            Store::open(other_db).unwrap().note(node).unwrap().text,
            "kept",
            "nothing is saved into the other database"
        );
    }

    /// A workspace whose recorded database is another folder's is told so,
    /// once, when its pane opens that database.
    #[gpui_kit::test]
    fn a_recorded_database_of_another_folder_is_told_to_the_user(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let dir = crate::TestDir::new();
        let (root, other) = (
            dir.0.clone(),
            dir.0.join("elsewhere").join("project-tasks.db"),
        );
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        {
            let store = Store::open(other.clone()).unwrap();
            store.add_project("Other", None).unwrap();
        }
        std::fs::create_dir_all(root.join(gentle_core::tasks_db_path::FOLDER)).unwrap();
        std::fs::write(
            root.join(gentle_core::tasks_db_path::FOLDER)
                .join(gentle_core::tasks_db_path::FILE),
            gentle_core::tasks_db_path::to_text(&other),
        )
        .unwrap();
        let (workspace, mut cx) = drawn_workspaces(cx, vec![space_with("app", &[1])], 0, 1280., 1.);
        cx.run_until_parked();
        let before = cx.update(|window, cx| window.notifications(cx).len());
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.spaces[0].root = root.clone();
                ws.select_right_tool(LayoutTool::Projects, window, cx);
            })
        });
        cx.run_until_parked();
        // The tell goes out when the pane is drawn.
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            before + 1,
            "the user is told about the other folder's database"
        );
        let pane = docked_pane(&workspace, &mut cx);
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.close_database(cx)));
        cx.run_until_parked();
        assert!(
            drawn(&mut cx, "projects-no-database").is_some(),
            "closed in the docked pane: no database, and a way to open one"
        );
    }

    /// A shown tab of another machine leaves the pane no database, so the
    /// Notes dialog of the last list doesn't stay open over it: its Save
    /// would have nowhere to go.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_tab_of_another_machine_closes_the_notes_dialog(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = crate::TestDir::new();
        let (fixture, mut cx) = notes_workspace(cx, &dir.0);
        open_notes(fixture.backend, &mut cx);
        assert!(notes_open(&fixture.workspace, &mut cx));

        // A saved machine with a relay terminal shown as the focused tab.
        let saved = crate::features::remote::SavedMachine {
            name: "studio".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:studio-notes".into(),
        };
        let hello = serde_json::json!({"type": "hello", "version": 1});
        let (follower, _peer) =
            crate::features::workspace::sidebars::machines::launcher_tests::relay_pair();
        let (desktop, _shell) =
            crate::features::workspace::sidebars::machines::launcher_tests::relay_pair();
        let fingerprint = saved.fingerprint.clone();
        cx.update(|window, cx| {
            crate::features::remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            crate::features::remote::serve_machine(saved, follower, &hello, vec![], cx);
            let terminal = crate::features::remote::RelayTerminal::for_test(desktop, "shell");
            fixture.workspace.update(cx, |ws, cx| {
                ws.show_relay_terminal(fingerprint, "studio".into(), terminal, None, window, cx);
                ws.sync_docked(window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            fixture
                .workspace
                .read_with(&cx, |ws, cx| ws.focused_machine(cx)),
            Some("SHA256:studio-notes".into()),
            "the shown tab works on another machine"
        );
        assert!(
            !notes_open(&fixture.workspace, &mut cx),
            "the dialog doesn't outlive the database it was opened on"
        );
    }

    /// Pressing a row's notes chip draws the dialog over the whole window,
    /// centred in it, as the workspace's modal (S4).
    #[gpui_kit::test]
    fn the_notes_dialog_opens_centred_over_the_whole_window(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let (fixture, mut cx) = notes_workspace(cx, &dir.0);
        let selector: &'static str =
            Box::leak(format!("projects-notes-chip-{}", fixture.backend).into_boxed_str());
        assert!(drawn(&mut cx, "projects-notes").is_none(), "closed before");
        let chip = open_notes(fixture.backend, &mut cx);
        assert!(
            drawn(&mut cx, selector).is_some(),
            "the chip that opened it is the pane's"
        );
        assert!(
            notes_open(&fixture.workspace, &mut cx),
            "it is the workspace's overlay"
        );
        let dialog = drawn(&mut cx, "projects-notes").expect("the dialog is drawn");
        let panel = drawn(&mut cx, "projects-notes-panel").expect("its panel");
        let window = cx.update(|window, _| window.viewport_size());
        // Over the window, not over the pane: it spans the window's width,
        // the chip's row aside, and covers the chip's row.
        assert!(
            dialog.left() >= px(0.) && dialog.right() <= window.width,
            "the dialog {dialog:?} is across the window {window:?}"
        );
        assert!(
            dialog.right() - dialog.left() > 2. * (chip.right() - chip.left()),
            "the dialog {dialog:?} is wider than the pane's chip {chip:?}"
        );
        assert!(
            dialog.left() < chip.left()
                && dialog.right() > chip.right()
                && dialog.top() < chip.top()
                && dialog.bottom() > chip.bottom(),
            "the dialog {dialog:?} covers the chip {chip:?}"
        );
        // Centred in it.
        let middle = |a: Pixels, b: Pixels| (f32::from(a) + f32::from(b)) / 2.;
        assert!(
            (middle(panel.left(), panel.right()) - middle(dialog.left(), dialog.right())).abs()
                < 1.,
            "the panel {panel:?} is centred across the dialog {dialog:?}"
        );
        assert!(
            (middle(panel.top(), panel.bottom()) - middle(dialog.top(), dialog.bottom())).abs()
                < 1.,
            "the panel {panel:?} is centred down the dialog {dialog:?}"
        );
        assert!(
            panel.left() >= px(0.)
                && panel.top() >= px(0.)
                && panel.right() <= window.width
                && panel.bottom() <= window.height,
            "the panel {panel:?} sits inside the window {window:?}"
        );
    }

    /// Save stores the note's text and closes the dialog; reopening shows
    /// what was saved.
    #[gpui_kit::test]
    fn saving_through_the_dialog_stores_the_note_and_closes_it(cx: &mut TestAppContext) {
        let dir = scratch("save");
        let (fixture, mut cx) = notes_workspace(cx, &dir);
        let backend = fixture.backend;
        open_notes(backend, &mut cx);
        // The text area has the keyboard: typing goes into the note.
        cx.simulate_keystrokes("shipit");
        cx.run_until_parked();
        click(&mut cx, "projects-notes-save");
        assert!(
            !notes_open(&fixture.workspace, &mut cx),
            "the dialog closed"
        );
        assert!(
            drawn(&mut cx, "projects-notes").is_none(),
            "nothing is drawn"
        );
        let note = fixture.store.note(backend).unwrap();
        assert_eq!(note.text, "shipit");
        assert!(fixture.store.has_note(backend).unwrap());
        // Reopening shows what was saved.
        open_notes(backend, &mut cx);
        let (dialog, _) = open_dialog(&fixture, &mut cx);
        assert_eq!(
            dialog.read_with(&cx, |dialog, cx| dialog.text(cx)),
            "shipit"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A file imported in the dialog is saved with the note; reopened, the
    /// dialog lists it again and saving again keeps it.
    #[gpui_kit::test]
    fn saving_through_the_dialog_stores_the_files_and_reopening_shows_them(
        cx: &mut TestAppContext,
    ) {
        let dir = scratch("files");
        let (fixture, mut cx) = notes_workspace(cx, &dir);
        let backend = fixture.backend;
        open_notes(backend, &mut cx);
        // The prompt isn't driven: the file arrives as an import would.
        let (dialog, _) = open_dialog(&fixture, &mut cx);
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.import_files(
                    vec![("steps.md".to_string(), b"one\ntwo\n".to_vec())],
                    window,
                    cx,
                )
            })
        });
        click(&mut cx, "projects-notes-save");
        assert!(
            !notes_open(&fixture.workspace, &mut cx),
            "the dialog closed"
        );
        let files = fixture.store.note(backend).unwrap().files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "steps.md");
        assert_eq!(files[0].data, b"one\ntwo\n");

        open_notes(backend, &mut cx);
        assert!(
            drawn(&mut cx, "projects-notes-file-0").is_some(),
            "the saved file is drawn as a chip"
        );
        click(&mut cx, "projects-notes-save");
        let files = fixture.store.note(backend).unwrap().files;
        assert_eq!(files.len(), 1, "saving again keeps what was loaded");
        assert_eq!(files[0].data, b"one\ntwo\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Cancel and Escape close the dialog and store nothing of what was
    /// typed.
    #[gpui_kit::test]
    fn cancelling_or_escaping_the_dialog_leaves_the_store_unchanged(cx: &mut TestAppContext) {
        let dir = scratch("cancel");
        let (fixture, mut cx) = notes_workspace(cx, &dir);
        let backend = fixture.backend;
        fixture.store.save_note(backend, "Kept", &[], &[]).unwrap();
        open_notes(backend, &mut cx);
        cx.simulate_keystrokes("andmore");
        cx.run_until_parked();
        click(&mut cx, "projects-notes-cancel");
        assert!(!notes_open(&fixture.workspace, &mut cx), "Cancel closed it");
        assert_eq!(fixture.store.note(backend).unwrap().text, "Kept");

        open_notes(backend, &mut cx);
        assert!(notes_open(&fixture.workspace, &mut cx), "open again");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!notes_open(&fixture.workspace, &mut cx), "Escape closed it");
        assert!(drawn(&mut cx, "projects-notes").is_none());
        assert_eq!(fixture.store.note(backend).unwrap().text, "Kept");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An image the open dialog asks for (a double-click) opens in the image
    /// pane, as the pane's own event does.
    #[gpui_kit::test]
    fn an_image_asked_by_the_dialog_reaches_the_workspace(cx: &mut TestAppContext) {
        // The note-file folder is shared: one test changes its permissions
        // and removes it, so this one waits for its turn.
        let _folder = NOTE_FOLDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A real PNG: the dialog decodes what it pastes, so a bare header
        // would be skipped.
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 3, image::Rgba([7; 4]))
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("a small PNG encodes");
        let encoded = cursor.into_inner();
        let png: &[u8] = &encoded;
        let dir = scratch("image");
        let (fixture, mut cx) = notes_workspace(cx, &dir);
        cx.update(|_, cx| {
            // A stand-in file pane, as the pane tests install.
            let factories = PaneFactories::get(cx);
            cx.set_global(PaneFactories {
                file: Some(Rc::new(|_, _, cx| crate::shared::pane::PaneItem {
                    kind: PaneKind::File,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "note.png".into()),
                    unsaved: Some(Rc::new(|_| false)),
                })),
                ..factories
            });
        });
        open_notes(fixture.backend, &mut cx);
        let (dialog, _) = open_dialog(&fixture, &mut cx);
        // A pasted image, asked for as a double-click does.
        let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png.to_vec());
        cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&image)));
        click(&mut cx, "projects-notes-paste-image");
        assert!(
            drawn(&mut cx, "projects-notes-image-0").is_some(),
            "the pasted image shows"
        );
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.open_image(0, cx)));
        cx.run_until_parked();
        let shown = fixture.workspace.read_with(&cx, |ws, _| {
            ws.panes
                .values()
                .filter(|pane| pane.item.kind == PaneKind::File)
                .filter_map(|pane| pane.path.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(shown.len(), 1, "one file pane shows the image");
        assert_eq!(std::fs::read(&shown[0]).unwrap(), png);
        std::fs::remove_file(&shown[0]).ok();
        std::fs::remove_dir_all(&dir).ok();
    }
}
