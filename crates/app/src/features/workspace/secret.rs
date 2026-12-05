//! `gentle-secret` requests (`features/secret`): the conversation whose
//! agent the command runs under shows the dialog, in front: a screen over
//! the window (Configuration, the welcome, …) steps aside until it is
//! answered, and a canvas's hidden agent card shows again.

use std::sync::mpsc::Sender;

use gentle_core::secret::{Request, capabilities, error, owner};
use serde_json::Value;

use super::*;

impl Workspace {
    /// Answer or show a `gentle-secret` request from the process whose
    /// `ancestors` (itself first, read off the UI thread) are given: only a
    /// command under one of this window's agents gets an answer other than
    /// `no_session`, and only one dialog shows per conversation. True when
    /// a dialog opened.
    pub fn secret_request(
        &mut self,
        id: u64,
        ancestors: &[u32],
        request: Request,
        reply: Sender<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let agents: Vec<_> = self
            .agents(cx)
            .into_iter()
            .filter_map(|(pane, session)| {
                let pid = session.read(cx).backend_pid()?;
                Some((pane, session, pid))
            })
            .collect();
        let pids: Vec<u32> = agents.iter().map(|(_, _, pid)| *pid).collect();
        let Some(index) = owner(ancestors, &pids) else {
            let _ = reply.send(error(
                "no_session",
                "gentle-secret only works under an agent of this Gentle Shell app",
            ));
            return false;
        };
        let (pane, session, _) = agents[index].clone();
        if !request.opens_dialog() {
            let _ = reply.send(capabilities());
            return false;
        }
        self.show_secret(id, pane, session, request, reply, window, cx)
    }

    /// Show request `id` over `session` (shown in `pane`), with nothing of
    /// the window in front of it. A dialog the user couldn't see is never
    /// left waiting: it answers `closed` instead.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_secret(
        &mut self,
        id: u64,
        pane: PaneId,
        session: Entity<SessionView>,
        request: Request,
        reply: Sender<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if session.read(cx).has_secret_dialog() {
            let _ = reply.send(error(
                "busy",
                "a secret dialog is already open in this conversation",
            ));
            return false;
        }
        if self.tab_of(pane).is_none() {
            let _ = reply.send(error(
                "closed",
                "the conversation that asked isn't open in a tab of the window",
            ));
            return false;
        }
        // A screen over the window steps aside, kept as it is (an install
        // the welcome runs goes on) and back once the dialog is answered.
        // One already parked for another dialog stays the one to return to.
        if let Some(overlay) = self.overlay.take()
            && self.secret_parked.is_none()
        {
            self.secret_parked = Some(overlay);
        }
        if let Some(agents) = self.agents_overlay_session(cx) {
            agents.update(cx, |s, cx| s.close_agents_panel(cx));
        }
        self.pane_mode = false;
        // The user must see it: its workspace and tab come forward first, so
        // the dialog takes the keyboard after the tab does; a canvas shows
        // its agent card if it was hidden.
        self.reveal_pane(pane, window, cx);
        if let Some(canvas) = self.canvas_view(pane)
            && canvas
                .read(cx)
                .agent_session()
                .is_some_and(|agent| agent == session)
        {
            canvas.update(cx, |canvas, cx| canvas.show_agent(cx));
        }
        session.update(cx, |s, cx| {
            s.open_secret_dialog(id, request, reply, window, cx)
        });
        cx.notify();
        true
    }

    /// The command behind secret request `id` ended: its dialog closes
    /// without an answer.
    pub fn secret_gone(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        for (_, session) in self.agents(cx) {
            session.update(cx, |s, cx| s.close_secret_dialog(id, window, cx));
        }
    }

    /// Once no secret dialog is open, the screen that stepped aside for one
    /// comes back, unless the user opened another meanwhile.
    pub(super) fn restore_after_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.secret_parked.is_none()
            || self
                .agents(cx)
                .iter()
                .any(|(_, session)| session.read(cx).has_secret_dialog())
        {
            return;
        }
        let Some((overlay, subscription)) = self.secret_parked.take() else {
            return;
        };
        if self.overlay.is_none() {
            self.show_overlay(overlay, subscription, window, cx);
        }
    }

    /// Every conversation in every workspace (a canvas's floating agent
    /// included) and the pane that shows it, in pane order.
    fn agents(&self, cx: &App) -> Vec<(PaneId, Entity<SessionView>)> {
        let mut agents: Vec<_> = self
            .panes
            .iter()
            .filter_map(|(id, pane)| {
                let session = pane.session.clone().or_else(|| {
                    self.canvas_view(*id)
                        .and_then(|canvas| canvas.read(cx).agent_session())
                })?;
                Some((*id, session))
            })
            .collect();
        agents.sort_by_key(|(id, _)| *id);
        agents
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::secret::Request;
    use gpui_kit::TestAppContext;

    use super::super::tab_panel::tests::with_workspace;
    use super::{Overlay, PaneKind, SavedPane, Space};

    const ASK: &str = r#"{"op":"ask","title":"Secret requested"}"#;

    /// L7.5/L8: a screen over the window (here the docs; the first-run
    /// welcome in L8) steps aside for a secret dialog, kept as it was, and
    /// comes back once the dialog is answered. A conversation no tab shows
    /// answers `closed` instead of waiting for a dialog nobody can see.
    #[gpui::test]
    fn a_secret_dialog_comes_in_front_of_the_screen_over_the_window(cx: &mut TestAppContext) {
        let _count = crate::platform::instance::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("gs-secret-front-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // A folder that's gone, so the agent starts no backend.
        let saved = SavedPane {
            kind: PaneKind::Agent,
            cwd: root.join("gone"),
            path: None,
            session: None,
            title: None,
        };
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let pane = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            ws.push_pane_tab(pane, window, cx);
            let session = ws.panes[&pane].session.clone().unwrap();
            ws.open_docs(window, cx);
            let docs = match &ws.overlay {
                Some((Overlay::Docs(view), _)) => view.entity_id(),
                _ => panic!("the docs screen is open"),
            };

            let (reply, answers) = std::sync::mpsc::channel();
            let request = Request::parse(ASK).unwrap();
            assert!(ws.show_secret(1, pane, session.clone(), request, reply, window, cx));
            assert!(ws.overlay.is_none(), "the screen stepped aside");
            assert!(session.read(cx).has_secret_dialog());
            // Still waiting: the screen stays aside.
            ws.restore_after_secret(window, cx);
            assert!(ws.overlay.is_none());

            session.update(cx, |s, cx| s.close_secret_dialog(1, window, cx));
            ws.restore_after_secret(window, cx);
            match &ws.overlay {
                Some((Overlay::Docs(view), _)) => {
                    assert_eq!(view.entity_id(), docs, "the same screen, as it was")
                }
                _ => panic!("the docs screen came back"),
            }
            assert!(answers.try_recv().is_err(), "a gone command gets nothing");

            // An agent no tab holds can't show what it asks.
            let hidden = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            let unseen = ws.panes[&hidden].session.clone().unwrap();
            let (reply, answers) = std::sync::mpsc::channel();
            let request = Request::parse(ASK).unwrap();
            assert!(!ws.show_secret(2, hidden, unseen.clone(), request, reply, window, cx));
            assert_eq!(answers.try_recv().unwrap()["error"]["kind"], "closed");
            assert!(!unseen.read(cx).has_secret_dialog());
            assert!(ws.overlay.is_some(), "nothing stepped aside for it");
        });
        std::fs::remove_dir_all(&root).unwrap();
    }
}
