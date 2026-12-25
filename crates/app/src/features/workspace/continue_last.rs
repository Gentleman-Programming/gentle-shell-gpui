//! "Continue last session": resume the newest saved conversation of a
//! workspace's folder that no agent tab of the window already shows.

use super::*;
use crate::features::sessions::{newest_unopened, project_sessions, resolved_open_paths};
use crate::shared::language;

impl Workspace {
    /// Continue the last session of the shown workspace (palette command).
    pub(super) fn continue_last_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.continue_last_session_in(self.current, window, cx);
    }

    /// Continue the last session of workspace `index`: its newest saved
    /// session not already open in a tab of this window, opened in a new agent
    /// tab there. Says so and changes nothing when none is left.
    pub(super) fn continue_last_session_in(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, root)) = self
            .spaces
            .get(index)
            .map(|space| (space.id, space.root.clone()))
        else {
            self.notice_no_session(window, cx);
            return;
        };
        // Like Sessions, a tab following another machine's session reads that
        // machine's conversations, never this computer's files.
        if let Some(reason) = self
            .space_active_session(index)
            .and_then(|session| self.remote_refusal(Some(&session), cx))
        {
            window.push_notification(Notification::info(reason), cx);
            return;
        }
        // Each tab's file as this computer spells it, mapped through its own
        // folder's backend (a WSL tab reports the distro's Linux path).
        let open_snapshot: Vec<PathBuf> = self
            .open_conversations(cx)
            .iter()
            .map(|tab| tab.host_file(cx))
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            let (sessions, resolved, backend, owner) = cx
                .background_executor()
                .spawn(async move {
                    // All of it may read files or ask the folder's backend
                    // (its agent home, its user's home): never on the UI
                    // thread. The app's home is the saved backend's first,
                    // read with its owner as one snapshot.
                    let app = crate::features::backend::app_agent_home();
                    let (sessions, backend, owner) = project_sessions(&app, &root);
                    let resolved = resolved_open_paths(&open_snapshot, &backend);
                    (sessions, resolved, backend, owner)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                // The workspace may have moved, been renamed or removed since
                // the lookup began: resolve it by its runtime identity.
                let Some(index) = this.spaces.iter().position(|space| space.id == id) else {
                    return;
                };
                // Another continuation may have opened the candidate meanwhile:
                // choose again against the tabs open now, right before opening.
                // No filesystem call here: tabs in `resolved` use their
                // resolved file, tabs added since their pure lexical identity.
                // Accepted trade-off: a tab opened during the listing under a
                // symlinked spelling of a session file isn't matched to it,
                // rather than resolving that path on the UI thread.
                let open: Vec<PathBuf> = this
                    .open_conversations(cx)
                    .iter()
                    .map(|tab| tab.host_file(cx))
                    .collect();
                match newest_unopened(&sessions, &open, &resolved, &backend) {
                    Some(session) => {
                        this.open_continued_session(index, session, &owner, window, cx)
                    }
                    None => this.notice_no_session(window, cx),
                }
            });
        })
        .detach();
    }

    fn notice_no_session(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(
            Notification::info(language::text(cx, "workspace.continue_last_session.none")),
            cx,
        );
    }

    /// The agent the workspace's tabs act on, as `active_session` does for
    /// the shown workspace.
    fn space_active_session(&self, index: usize) -> Option<Entity<SessionView>> {
        let space = self.spaces.get(index)?;
        let session = |id: &PaneId| self.panes.get(id).and_then(|p| p.session.clone());
        let shown = space.tabs.get(space.active)?;
        shown
            .focused()
            .and_then(|id| session(&id))
            .or_else(|| shown.leaves().iter().find_map(session))
            .or_else(|| {
                space
                    .tabs
                    .iter()
                    .flat_map(|tab| tab.leaves())
                    .find_map(|id| session(&id))
            })
    }

    /// Open `session` as a new agent tab of workspace `index`, or say why it
    /// cannot when its folder would open on another backend than the store
    /// `owner` that keeps it.
    fn open_continued_session(
        &mut self,
        index: usize,
        session: gentle_core::sessions::SessionSummary,
        owner: &gentle_core::backend::Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.spaces.get(index).map(|space| space.root.clone()) else {
            return;
        };
        let cwd = if session.cwd.as_os_str().is_empty() {
            root
        } else {
            session.cwd.clone()
        };
        if let Some(reason) = crate::features::sessions::other_backend_refusal(owner, &cwd, cx) {
            window.push_notification(Notification::info(reason), cx);
            return;
        }
        if index != self.current {
            self.switch_workspace(index, window, cx);
        }
        let Some(space) = self.spaces.get_mut(index) else {
            return;
        };
        space.sidebar_expanded = true;
        self.open_tab(PaneKind::Agent, cwd, None, Some(session.path), window, cx);
        self.schedule_save(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::super::view::tests::workspace_window;
    use super::super::{PaneKind, Workspace};
    use crate::features::session::InertTestBackend;
    use crate::features::sessions::other_backend_refusal as other_backend_reason;
    use gentle_core::backend::Backend;
    use gentle_core::sessions::SessionSummary;

    fn summary(path: &str, cwd: &str) -> SessionSummary {
        SessionSummary {
            path: PathBuf::from(path),
            id: "abc".into(),
            cwd: PathBuf::from(cwd),
            name: None,
            first_message: Some("Fix".into()),
            modified_ms: 0,
            message_count: 1,
            truncated: false,
            model: None,
        }
    }

    fn workspace(cx: &mut TestAppContext) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx) = workspace_window(cx);
        cx.update(|_, cx| cx.set_global(InertTestBackend(Default::default())));
        (workspace, cx)
    }

    /// S33: a session kept by a WSL distro's store whose folder would open
    /// on another backend is refused as a notification: no agent tab opens,
    /// the current workspace and its tabs stay, no workspace switches and no
    /// sidebar expands.
    #[gpui::test]
    fn a_continued_session_owned_by_another_distro_is_refused(cx: &mut TestAppContext) {
        let (workspace, mut wcx) = workspace(cx);
        let owner = Backend::Wsl {
            distro: "NoSuchGsDistroUbuntu".into(),
        };
        let session = summary(
            r"\\wsl.localhost\NoSuchGsDistroUbuntu\home\me\sessions\a.jsonl",
            r"C:\work-app",
        );
        wcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.spaces[0].sidebar_expanded = false;
                ws.spaces[1].sidebar_expanded = false;
                let root = ws.spaces[0].root.clone();
                ws.open_tab(PaneKind::Agent, root, None, None, window, cx);
            });
        });
        wcx.run_until_parked();
        let before = wcx.update(|window, cx| {
            let notices = window.notifications(cx).len();
            let ws = workspace.read(cx);
            (
                notices,
                ws.current,
                ws.spaces[0].tabs.len(),
                ws.spaces[1].tabs.len(),
                ws.panes.len(),
            )
        });
        let expected_reason = wcx
            .update(|_, cx| other_backend_reason(&owner, &session.cwd, cx))
            .expect("the Windows folder opens on another backend");
        assert!(!expected_reason.is_empty());

        wcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_continued_session(1, session, &owner, window, cx);
            });
        });
        wcx.run_until_parked();
        let after = wcx.update(|window, cx| {
            let notices = window.notifications(cx).len();
            let ws = workspace.read(cx);
            (
                ws.current,
                ws.spaces[0].tabs.len(),
                ws.spaces[1].tabs.len(),
                ws.panes.len(),
                ws.spaces[0].sidebar_expanded,
                ws.spaces[1].sidebar_expanded,
                notices,
            )
        });
        assert_eq!(
            (after.0, after.1, after.2, after.3),
            (before.1, before.2, before.3, before.4),
            "no agent tab opens and the current workspace keeps its tabs"
        );
        assert!(!after.4, "the current workspace's sidebar stays as it was");
        assert!(!after.5, "the target workspace's sidebar stays collapsed");
        assert_eq!(
            after.6,
            before.0 + 1,
            "the refusal's reason is shown as a notification"
        );
    }

    /// S33 preserved: a session owned by this computer opens as before, with
    /// the same path and cwd.
    #[gpui::test]
    fn a_continued_local_session_opens_with_the_same_path_and_cwd(cx: &mut TestAppContext) {
        let (workspace, mut wcx) = workspace(cx);
        let session = summary(r"C:\Users\me\sessions\a.jsonl", r"C:\work\app");
        let expected_cwd = session.cwd.clone();
        let expected_path = session.path.clone();
        wcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_continued_session(1, session, &Backend::Local, window, cx);
            });
        });
        wcx.run_until_parked();
        wcx.update(|_, cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.current, 1);
            assert!(ws.spaces[1].sidebar_expanded);
            let pane = ws
                .panes
                .values()
                .find(|pane| pane.item.kind == PaneKind::Agent)
                .expect("an agent tab opened");
            assert_eq!(pane.cwd, expected_cwd);
            assert_eq!(pane.session_file.as_ref(), Some(&expected_path));
        });
    }

    /// S33 preserved: a session in its own distro's folder opens as before,
    /// with the same path and cwd.
    #[gpui::test]
    fn a_continued_session_in_its_own_distro_opens_with_the_same_path_and_cwd(
        cx: &mut TestAppContext,
    ) {
        let (workspace, mut wcx) = workspace(cx);
        let owner = Backend::Wsl {
            distro: "NoSuchGsDistroUbuntu".into(),
        };
        let session = summary(
            r"\\wsl.localhost\NoSuchGsDistroUbuntu\home\me\proj\sessions\a.jsonl",
            r"\\wsl.localhost\NoSuchGsDistroUbuntu\home\me\proj",
        );
        let expected_cwd = session.cwd.clone();
        let expected_path = session.path.clone();
        wcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_continued_session(1, session, &owner, window, cx);
            });
        });
        wcx.run_until_parked();
        wcx.update(|_, cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.current, 1);
            assert!(ws.spaces[1].sidebar_expanded);
            let pane = ws
                .panes
                .values()
                .find(|pane| pane.item.kind == PaneKind::Agent)
                .expect("an agent tab opened");
            assert_eq!(pane.cwd, expected_cwd);
            assert_eq!(pane.session_file.as_ref(), Some(&expected_path));
        });
    }
}
