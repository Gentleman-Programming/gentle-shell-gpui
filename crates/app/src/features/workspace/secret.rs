//! `gentle-secret` requests (`features/secret`): the conversation whose
//! agent the command runs under shows the dialog, in front.

use std::sync::mpsc::Sender;

use gentle_core::secret::{Request, capabilities, error};
use serde_json::Value;

use super::*;

impl Workspace {
    /// Answer or show a `gentle-secret` request from process `pid`: only a
    /// command under one of this window's agents gets an answer other than
    /// `no_session`, and only one dialog shows per conversation. True when
    /// a dialog opened.
    pub fn secret_request(
        &mut self,
        id: u64,
        pid: u32,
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
        let Some(index) = crate::features::secret::owner(pid, &pids) else {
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
        if session.read(cx).has_secret_dialog() {
            let _ = reply.send(error(
                "busy",
                "a secret dialog is already open in this conversation",
            ));
            return false;
        }
        // The user must see it: its workspace and tab come forward first, so
        // the dialog takes the keyboard after the tab does.
        self.reveal_pane(pane, window, cx);
        session.update(cx, |s, cx| {
            s.open_secret_dialog(id, request, reply, window, cx)
        });
        true
    }

    /// The command behind secret request `id` ended: its dialog closes
    /// without an answer.
    pub fn secret_gone(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        for (_, session) in self.agents(cx) {
            session.update(cx, |s, cx| s.close_secret_dialog(id, window, cx));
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
