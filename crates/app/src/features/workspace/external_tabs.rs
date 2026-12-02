//! Native tabs that observe existing local or SSH agent runtimes. External
//! workspaces are transient containers, never desktop filesystem roots.
use super::*;
use crate::features::external_discovery::{ExternalAgentRequest, ExternalAgentView, ExternalDiscovery, WorkspaceKey};

impl Workspace {
    pub(super) fn external_space(&self) -> Option<&WorkspaceKey> {
        self.space().and_then(|space| space.external.as_ref())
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

        let index = self.spaces.iter().position(|space| space.external.as_ref() == Some(&request.workspace))
            .unwrap_or_else(|| {
                let folder = request.workspace.cwd.rsplit(['/', '\\']).find(|part| !part.is_empty())
                    .unwrap_or(&request.workspace.cwd);
                let name = format!("External · {} · {folder}", request.workspace.source);
                let index = self.push_space(Some(name), PathBuf::new());
                self.spaces[index].external = Some(request.workspace.clone());
                index
            });
        let view = cx.new(|cx| ExternalAgentView::new(descriptor, cx));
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
        } else {
            self.spaces[index].active = tab_index;
            self.switch_workspace(index, window, cx);
        }
        view.update(cx, |view, cx| view.connect(cx));
        cx.notify();
        true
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
