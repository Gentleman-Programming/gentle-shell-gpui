//! Native tabs that observe existing local or SSH agent runtimes. External
//! workspaces are transient containers, never desktop filesystem roots.
use super::*;
use crate::features::external_discovery::{ExternalAgentDescriptor, ExternalAgentRequest, ExternalAgentView, ExternalDiscovery, WorkspaceKey};

impl Workspace {
    pub(super) fn external_space(&self) -> Option<&WorkspaceKey> {
        self.space().and_then(|space| space.external.as_ref())
    }

    /// Project tools use native paths only for the explicitly local source.
    /// The transient workspace's stored root stays empty, so agent creation
    /// and persistence cannot accidentally treat an external workspace as native.
    pub(crate) fn project_tools_root(&self) -> Option<PathBuf> {
        match self.external_space() {
            None => Some(self.root()),
            Some(key) => {
                let path = key.local_project_path()?;
                // A local Bridge runtime is not necessarily in the app's
                // configured WSL/container backend. Do not redirect it there.
                matches!(crate::features::backend::for_tab(&path), gentle_core::backend::Backend::Local)
                    .then_some(path)
            }
        }
    }

    pub(super) fn new_external_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<PaneId> {
        use crate::features::terminal::{TerminalEvent, TerminalView};
        let key = self.external_space()?.clone();
        let view = if let Some(path) = key.local_project_path() {
            if !matches!(crate::features::backend::for_tab(&path), gentle_core::backend::Backend::Local) {
                window.push_notification(Notification::warning("The external local workspace is not a native local backend"), cx);
                return None;
            }
            if !path.is_dir() { window.push_notification(Notification::warning("External workspace folder is unavailable"), cx); return None; }
            cx.new(|cx| TerminalView::new(path, window, cx))
        } else {
            let result = cx.try_global::<ExternalDiscovery>().ok_or("External discovery unavailable".to_owned())
                .and_then(|catalog| catalog.remote_git_target(&key)).and_then(|target| target.terminal_argv());
            let argv = match result { Ok(argv) => argv, Err(error) => { window.push_notification(Notification::warning(error), cx); return None; } };
            let label = format!("{} · {}", key.source, key.cwd);
            cx.new(|cx| TerminalView::new_ssh(argv, label, window, cx))
        };
        let id = self.alloc_id();
        let subscription = cx.subscribe_in(&view, window, move |this, _, event: &TerminalEvent, window, cx| match event {
            TerminalEvent::Exited => this.close_pane_now(id, window, cx),
            TerminalEvent::CloseRequested => this.close_pane(id, window, cx),
            TerminalEvent::TitleChanged => { this.refresh_titles(cx); cx.notify(); }
        });
        let focus = view.read(cx).focus_handle(cx);
        let title = view.read(cx).title();
        self.panes.insert(id, Pane {
            item: PaneItem { kind: PaneKind::Terminal, view: view.clone().into(), focus,
                title: Rc::new({ let view = view.clone(); move |cx| view.read(cx).title() }), unsaved: None },
            session: None, cwd: PathBuf::new(), path: None, session_file: None, conversation: 0,
            title, running: false, needs_you: false, _subscriptions: vec![subscription],
        });
        Some(id)
    }

    fn open_remote_file(&mut self, event: &crate::features::files::OpenRemoteFile, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| crate::features::files::FileView::open_remote(event.target.clone(), event.rel.clone(), window, cx));
        let focus = view.read(cx).focus_handle(cx);
        let title = view.read(cx).title();
        let id = self.alloc_id();
        self.panes.insert(id, Pane {
            item: PaneItem { kind: PaneKind::File, view: view.clone().into(), focus,
                title: Rc::new({ let view = view.clone(); move |cx| view.read(cx).title() }),
                unsaved: Some(Rc::new({ let view = view.clone(); move |cx| view.read(cx).has_unsaved() })) },
            session: None, cwd: PathBuf::new(), path: None, session_file: None, conversation: 0,
            title, running: false, needs_you: false, _subscriptions: Vec::new(),
        });
        // Never replace an existing preview containing unsaved edits.
        if self.tab().is_some_and(|tab| tab.leaves().into_iter().any(|id| self.panes.get(&id).is_some_and(|p| p.item.kind == PaneKind::File && p.item.unsaved.as_ref().is_some_and(|u| u(cx))))) {
            self.push_pane_tab(id, window, cx);
        } else { self.place_preview(id, window, cx); }
        cx.notify();
    }

    pub(super) fn open_remote_diff(&mut self, event: &crate::features::files::RemoteDiff, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| crate::features::files::FileView::remote_diff(event.target.clone(), event.rel.clone(), event.commit.clone(), window, cx));
        let focus = view.read(cx).focus_handle(cx);
        let title = view.read(cx).title();
        let id = self.alloc_id();
        self.panes.insert(id, Pane {
            item: PaneItem {
                kind: PaneKind::File,
                view: view.into(),
                focus,
                title: Rc::new({
                    let title = title.clone();
                    move |_| title.clone()
                }),
                unsaved: None,
            },
            session: None,
            cwd: PathBuf::new(),
            path: None,
            session_file: None,
            conversation: 0,
            title,
            running: false,
            needs_you: false,
            _subscriptions: Vec::new(),
        });
        self.place_preview(id, window, cx);
        cx.notify();
    }

    fn open_external_history(&mut self, event: &crate::features::history::OpenTargetHistory, window: &mut Window, cx: &mut Context<Self>) {
        if self.external_space().is_none() { return; }
        let owner = self.external_space().cloned();
        let view = cx.new(|cx| crate::features::history::HistoryView::new_external_full(event.0.clone(), event.1.clone(), window, cx));
        let subscription = cx.subscribe_in(&view, window, move |this, _, event: &crate::features::files::RemoteDiff, window, cx| {
            if this.external_space() == owner.as_ref() { this.open_remote_diff(event, window, cx); }
        });
        let focus = view.read(cx).focus_handle(cx);
        let title = view.read(cx).title();
        let id = self.alloc_id();
        self.panes.insert(id, Pane {
            item: PaneItem {
                kind: PaneKind::History,
                view: view.into(),
                focus,
                title: Rc::new({ let title = title.clone(); move |_| title.clone() }),
                unsaved: None,
            },
            session: None,
            cwd: PathBuf::new(),
            path: None,
            session_file: None,
            conversation: 0,
            title,
            running: false,
            needs_you: false,
            _subscriptions: vec![subscription],
        });
        self.push_pane_tab(id, window, cx);
        cx.notify();
    }

    fn external_pane(&self, request: &ExternalAgentRequest, cx: &App) -> Option<PaneId> {
        self.panes.iter().find_map(|(id, pane)| {
            let view = pane.item.view.clone().downcast::<ExternalAgentView>().ok()?;
            let existing = view.read(cx).request();
            (existing.workspace.source == request.workspace.source && existing.instance == request.instance)
                .then_some(*id)
        })
    }

    pub(super) fn open_external_agent(
        &mut self, request: ExternalAgentRequest, window: &mut Window, cx: &mut Context<Self>,
    ) -> bool {
        // Repeated clicks reveal the exact existing pane even if its stream
        // disconnected. Never create another agent or another reader.
        if let Some(pane) = self.external_pane(&request, cx) {
            if self.overlay.is_some() { self.close_overlay(window, cx); }
            self.reveal_pane(pane, window, cx);
            return true;
        }
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return false; };
        if !catalog.can_open_agent(&request) {
            window.push_notification(Notification::warning("External session is unavailable or the reader limit has been reached."), cx);
            return false;
        }
        let Some(descriptor) = catalog.describe_agent(&request) else { return false; };
        if self.overlay.is_some() { self.close_overlay(window, cx); }

        self.place_external_agent(descriptor, window, cx);
        cx.notify();
        true
    }

    /// Open from Machines, using the same shared tab model as discovery.
    fn place_external_agent(
        &mut self, descriptor: ExternalAgentDescriptor, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let (space, tab) = self.add_external_agent(descriptor, window, cx);
        if space == self.current {
            self.activate(tab, window, cx);
        } else {
            self.spaces[space].active = tab;
            self.switch_workspace(space, window, cx);
        }
    }

    /// Catalog-only entry: never activates, connects or starts a backend.
    fn add_external_agent(
        &mut self, descriptor: ExternalAgentDescriptor, window: &mut Window, cx: &mut Context<Self>,
    ) -> (usize, usize) {
        let request = descriptor.request.clone();
        let index = self.spaces.iter().position(|space| space.external.as_ref() == Some(&request.workspace))
            .unwrap_or_else(|| {
                let folder = request.workspace.cwd.rsplit(['/', '\\']).find(|part| !part.is_empty())
                    .unwrap_or(&request.workspace.cwd);
                let name = format!("{folder} · {} · External", descriptor.machine);
                let index = self.push_space(Some(name), PathBuf::new());
                self.spaces[index].external = Some(request.workspace.clone());
                index
            });
        let view = cx.new(|cx| ExternalAgentView::new(descriptor, window, cx));
        view.update(cx, |view, cx| view.init_project_dock(cx));
        let project_subscription = cx.subscribe_in(&view, window, |this, agent, event: &crate::features::external_discovery::OpenRemoteProject, _, cx| {
            if this.active_external_agent().as_ref() == Some(agent) {
                this.reveal_external_project(event.0, cx);
            }
        });
        let providers_subscription = cx.subscribe_in(&view,window,|this,agent,_: &crate::features::external_discovery::OpenRemoteProviders,window,cx| {
            if this.active_external_agent().as_ref() == Some(agent) { this.open_providers(window,cx); }
        });
        let usage_subscription = cx.subscribe_in(&view,window,|this,agent,_: &crate::features::external_discovery::OpenRemoteUsage,window,cx| {
            if this.active_external_agent().as_ref() == Some(agent) { this.open_usage(window,cx); }
        });
        let close_project_subscription = cx.subscribe_in(&view, window, |this, agent, _: &crate::features::external_discovery::CloseRemoteProject, _, cx| {
            if this.active_external_agent().as_ref() == Some(agent) && this.sidebar_visible { this.toggle_sidebar(cx); }
        });
        let remote_diff_subscription = cx.subscribe_in(&view, window, |this, agent, event: &crate::features::files::RemoteDiff, window, cx| {
            if this.active_external_agent().as_ref() == Some(agent) {
                this.open_remote_diff(event, window, cx);
            }
        });
        let file_subscription = cx.subscribe_in(&view, window, |this, agent, event: &crate::features::files::OpenRemoteFile, window, cx| {
            if this.active_external_agent().as_ref() == Some(agent) { this.open_remote_file(event, window, cx); }
        });
        let history_subscription = cx.subscribe_in(&view, window, |this, agent, event: &crate::features::history::OpenTargetHistory, window, cx| {
            if this.active_external_agent().as_ref() == Some(agent) { this.open_external_history(event, window, cx); }
        });
        let local_changes_subscription = cx.subscribe_in(&view, window, |this, agent, event: &crate::features::files::ChangesEvent, window, cx| {
            if this.active_external_agent().as_ref() != Some(agent) || this.project_tools_root().is_none() { return; }
            match event {
                crate::features::files::ChangesEvent::OpenDiff(path) => this.open_diff(path.clone(), window, cx),
                crate::features::files::ChangesEvent::OpenFile(path) => this.open_file(path.clone(), window, cx),
                _ => {}
            }
        });
        let focus = view.read(cx).focus_handle();
        let title = view.read(cx).title();
        let pane_id = self.alloc_id();
        self.panes.insert(pane_id, Pane {
            item: PaneItem {
                kind: PaneKind::ExternalAgent,
                view: view.clone().into(),
                focus,
                title: Rc::new({
                    let view = view.clone();
                    move |cx| view.read(cx).navigation_title(cx)
                }),
                unsaved: None,
            },
            session: None,
            cwd: PathBuf::new(),
            path: None,
            session_file: None,
            conversation: 0,
            title,
            running: false,
            needs_you: false,
            _subscriptions: vec![project_subscription, providers_subscription, usage_subscription, close_project_subscription, remote_diff_subscription, local_changes_subscription, history_subscription, file_subscription],
        });
        // Build directly in the destination group. Unlike a native agent
        // pane it has no local backend to start on activation.
        let tab_id = self.alloc_id();
        let space = &mut self.spaces[index];
        // Preserve a user's collapsed workspace across subsequent discovery.
        space.tabs.push(Tab {
            id: tab_id,
            pinned: false,
            state: TabState::Built { tree: PaneTree::Leaf(pane_id), focused: pane_id },
        });
        (index, space.tabs.len() - 1)
    }

    /// Reconcile the shared navigation model, without opening chats or
    /// switching the active workspace. Previously selected viewers keep
    /// their offline history; catalog-only entries follow discovery.
    pub(super) fn sync_external_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return; };
        self.reconcile_external_agents(catalog.navigation_agents(), window, cx);
    }

    fn reconcile_external_agents(
        &mut self, agents: Vec<ExternalAgentDescriptor>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        use std::collections::BTreeSet;
        let identity = |request: &ExternalAgentRequest| (request.workspace.source.clone(), request.instance.clone());
        let discovered: BTreeSet<_> = agents.iter().map(|agent| identity(&agent.request)).collect();
        let mut existing = BTreeSet::new();
        let mut obsolete = BTreeSet::new();
        for (id, pane) in &self.panes {
            let Ok(view) = pane.item.view.clone().downcast::<ExternalAgentView>() else { continue; };
            let view = view.read(cx);
            let key = identity(view.request());
            if !discovered.contains(&key) && !view.was_selected() && Some(*id) != self.focused_pane() {
                obsolete.insert(*id);
            } else {
                existing.insert(key);
            }
        }
        let mut changed = false;
        // Remove only catalog-only panes that disappeared. An active viewer
        // must retain its transcript and must never be switched by a poll.
        for space in &mut self.spaces {
            for index in (0..space.tabs.len()).rev() {
                if space.tabs[index].focused().is_some_and(|id| obsolete.contains(&id)) {
                    space.tabs.remove(index);
                    tab_panel::after_removal(space, index);
                    changed = true;
                }
            }
        }
        for id in obsolete {
            // These panes never acquired a reader. Do not emit a discovery
            // notification while reconciling the catalog itself.
            self.panes.remove(&id);
        }
        for agent in agents {
            if existing.insert(identity(&agent.request)) {
                self.add_external_agent(agent, window, cx);
                changed = true;
            }
        }
        // Use the ordinary workspace-index bookkeeping for empty inactive
        // external groups; leave the current selection and open popups alone.
        if self.overlay.is_none() && self.open_menu.is_none() && self.badge_picker.is_none()
            && self.workspace_rename.is_none()
        {
            for index in (0..self.spaces.len()).rev() {
                if index != self.current && self.spaces[index].external.is_some()
                    && self.spaces[index].tabs.is_empty()
                {
                    self.delete_workspace(index, window, cx);
                    changed = true;
                }
            }
        }
        if changed {
            self.prune_tab_selection(cx);
            self.refresh_titles(cx);
            cx.notify();
        }
    }

    /// All tab/pane/workspace close paths use this method. A viewer releases
    /// only its own subscription; the original TUI remains alive.
    pub(super) fn release_pane(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if let Some(pane) = self.panes.remove(&pane)
            && let Ok(view) = pane.item.view.downcast::<ExternalAgentView>()
        {
            view.update(cx, |view, cx| view.disconnect(cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::{ExternalAgentDescriptor, ExternalAgentRequest, ExternalDiscovery, PaneKind, Space, WorkspaceKey};
    use crate::features::workspace::tab_panel::tests::with_workspace;

    fn descriptor(source: &str, cwd: &str, instance: &str) -> ExternalAgentDescriptor {
        ExternalAgentDescriptor {
            request: ExternalAgentRequest {
                workspace: WorkspaceKey { source: source.into(), cwd: cwd.into() },
                instance: instance.into(),
            },
            title: "test model".into(),
            machine: source.into(),
        }
    }

    #[gpui::test]
    fn discovery_populates_both_tab_layouts_without_activating_or_connecting(cx: &mut TestAppContext) {
        let local = Space::new("Desktop".into(), std::env::temp_dir());
        with_workspace(cx, vec![local], 0, |ws, window, cx| {
            cx.set_global(ExternalDiscovery::default());
            let agents = || (0..6).map(|i| descriptor("remote-a", "/project", &format!("agent-{i}")))
                .chain([descriptor("remote-b", "/project", "agent-0")]).collect::<Vec<_>>();
            ws.reconcile_external_agents(agents(), window, cx);
            assert_eq!(ws.current, 0);
            assert_eq!(ws.spaces.len(), 3);
            assert_eq!(ws.spaces[1].tabs.len(), 6);
            assert_eq!(ws.spaces[2].tabs.len(), 1);
            assert!(ws.panes.values().all(|pane| {
                !pane.item.view.clone().downcast::<super::ExternalAgentView>().unwrap().read(cx).was_selected()
            }));
            let ids: Vec<_> = ws.spaces[1].tabs.iter().map(|tab| tab.id).collect();
            ws.reconcile_external_agents(agents(), window, cx);
            assert_eq!(ids, ws.spaces[1].tabs.iter().map(|tab| tab.id).collect::<Vec<_>>());
            ws.switch_workspace(1, window, cx);
            assert_eq!(ws.agent_tabs(), vec![true; 6]);
            let active = ws.focused_pane().unwrap();
            ws.set_tab_layout(super::TabLayout::Vertical, cx);
            assert_eq!(ws.focused_pane(), Some(active));
            ws.set_tab_layout(super::TabLayout::Horizontal, cx);
            assert_eq!(ws.focused_pane(), Some(active));
            assert!(ws.sessions().is_empty());
            assert_eq!(ws.snapshot(cx).workspaces.len(), 1);
            // A selected runtime remains offline; unselected stale entries
            // disappear, including the now-empty second remote workspace.
            ws.reconcile_external_agents(Vec::new(), window, cx);
            assert_eq!(ws.focused_pane(), Some(active));
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.space().unwrap().tabs.len(), 1);
        });
    }

    #[gpui::test]
    fn closing_external_chat_leaves_running_agent_discoverable(cx: &mut TestAppContext) {
        let local = Space::new("Desktop".into(), std::env::temp_dir());
        with_workspace(cx, vec![local], 0, |ws, window, cx| {
            cx.set_global(ExternalDiscovery::default());
            let agent = descriptor("remote", "/project", "one");
            let request = agent.request.clone();
            ws.reconcile_external_agents(vec![agent.clone()], window, cx);
            assert!(ws.open_external_agent(request.clone(), window, cx));
            let pane = ws.focused_pane().unwrap();
            ws.close_tab_now(0, window, cx);
            assert!(!ws.panes.contains_key(&pane));
            assert_eq!(ws.current, 0);
            ws.reconcile_external_agents(vec![agent], window, cx);
            assert_eq!(ws.current, 0);
            let rediscovered = ws.external_pane(&request, cx).unwrap();
            let view = ws.panes[&rediscovered].item.view.clone().downcast::<super::ExternalAgentView>().unwrap();
            assert!(!view.read(cx).was_selected());
            assert!(ws.sessions().is_empty());
        });
    }

    #[gpui::test]
    fn native_external_tabs_are_grouped_deduplicated_and_not_persisted(cx: &mut TestAppContext) {
        let local = Space::new("Desktop".into(), std::env::temp_dir());
        with_workspace(cx, vec![local], 0, |ws, window, cx| {
            cx.set_global(ExternalDiscovery::default());
            let first = descriptor("remote-a", "/same/project", "one");
            let request = first.request.clone();
            ws.place_external_agent(first, window, cx);
            let first_pane = ws.focused_pane().unwrap();
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.agent_tabs(), [true]);
            assert!(ws.active_session().is_none());
            assert!(ws.sessions().is_empty());
            assert!(ws.saved_pane(first_pane, cx).is_none());
            assert!(ws.busy_titles([first_pane], cx).is_empty());

            ws.place_external_agent(descriptor("remote-a", "/same/project", "two"), window, cx);
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            assert!(ws.open_external_agent(request, window, cx));
            assert_eq!(ws.focused_pane(), Some(first_pane));
            assert_eq!(ws.space().unwrap().tabs.len(), 2);

            ws.place_external_agent(descriptor("remote-b", "/same/project", "one"), window, cx);
            assert_eq!(ws.spaces.len(), 3);
            assert_eq!(ws.space().unwrap().tabs.len(), 1);
            assert_eq!(ws.snapshot(cx).workspaces.len(), 1);
            assert_eq!(ws.snapshot(cx).current, 0);
            assert!(ws.sessions().is_empty());

            let before = ws.panes.len();
            ws.open_tab(PaneKind::Agent, std::env::temp_dir(), None, None, window, cx);
            assert_eq!(ws.panes.len(), before);
            ws.close_tab_now(0, window, cx);
            assert_eq!(ws.panes.len(), before - 1);
            assert_eq!(ws.spaces.len(), 2);
            assert!(ws.sessions().is_empty());
        });
    }
}
