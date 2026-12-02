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

    pub(super) fn open_remote_diff(&mut self, event: &crate::features::files::RemoteDiff, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| crate::features::files::FileView::remote_diff(event.target.clone(), event.rel.clone(), window, cx));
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
        // Cap the native panes too: a disappeared runtime can lose its stream
        // entry but its disconnected tab still occupies one viewer slot.
        if self.panes.values().filter(|pane| pane.item.kind == PaneKind::ExternalAgent).count() >= 4 {
            window.push_notification(Notification::warning("Close an external agent tab before opening another (maximum four)."), cx);
            return false;
        }
        if self.overlay.is_some() { self.close_overlay(window, cx); }

        let view = self.place_external_agent(descriptor, window, cx);
        view.update(cx, |view, cx| view.connect(cx));
        cx.notify();
        true
    }

    /// Place the view without starting any transport. This also lets the
    /// headless workspace tests exercise the real native tab lifecycle.
    fn place_external_agent(
        &mut self, descriptor: ExternalAgentDescriptor, window: &mut Window, cx: &mut Context<Self>,
    ) -> Entity<ExternalAgentView> {
        let request = descriptor.request.clone();
        let first_workspace = self.spaces.is_empty();
        let index = self.spaces.iter().position(|space| space.external.as_ref() == Some(&request.workspace))
            .unwrap_or_else(|| {
                let folder = request.workspace.cwd.rsplit(['/', '\\']).find(|part| !part.is_empty())
                    .unwrap_or(&request.workspace.cwd);
                let name = format!("External · {} · {folder}", request.workspace.source);
                let index = self.push_space(Some(name), PathBuf::new());
                self.spaces[index].external = Some(request.workspace.clone());
                index
            });
        let view = cx.new(|cx| ExternalAgentView::new(descriptor, window, cx));
        let focus = view.read(cx).focus_handle();
        let title = view.read(cx).title();
        let pane_id = self.alloc_id();
        self.panes.insert(pane_id, Pane {
            item: PaneItem {
                kind: PaneKind::ExternalAgent,
                view: view.clone().into(),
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
        // Build directly in the destination group. Unlike a native agent
        // pane it has no local backend to start on activation.
        let tab_id = self.alloc_id();
        let space = &mut self.spaces[index];
        space.sidebar_expanded = true;
        space.tabs.push(Tab {
            id: tab_id,
            pinned: false,
            state: TabState::Built { tree: PaneTree::Leaf(pane_id), focused: pane_id },
        });
        let tab_index = space.tabs.len() - 1;
        if index == self.current {
            self.activate(tab_index, window, cx);
            if first_workspace {
                if let Some(root) = self.project_tools_root() {
                    cx.emit(WorkspaceEvent::RootChanged(root));
                } else {
                    cx.emit(WorkspaceEvent::FilesVisibilityChanged(false));
                    if self.sidebar_visible {
                        let _ = self.ensure_remote_changes(window, cx);
                    }
                }
            }
        } else {
            self.spaces[index].active = tab_index;
            self.switch_workspace(index, window, cx);
        }
        view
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
            assert!(ws.busy_titles([first_pane]).is_empty());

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
