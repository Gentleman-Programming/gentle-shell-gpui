//! `gentle-secret` requests (`features/secret`): the conversation whose
//! agent the command runs under shows the dialog, in front: a screen over
//! the window (Configuration, the welcome, …) steps aside until no dialog
//! waits, and a canvas's hidden agent card shows again. A screen set aside
//! is never dropped: screens set aside stack up, and each comes back once
//! nothing is shown over the window.

use std::sync::mpsc::Sender;

use gentle_core::secret::{Request, capabilities, error, owner};
use serde_json::Value;

use super::*;

/// Why a request a server routed here gets `no_session`: no tab follows
/// its session (the server takes it as this app declining, and other
/// clients may still answer).
pub(super) const NO_TAB_FOLLOWS: &str =
    "no tab of this Gentle Shell app follows the session that asked";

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

    /// Answer or show a `gentle-secret` request a server routed here by the
    /// asking agent's token: the tab following `served`, a session of
    /// `machine` (this machine's server, or another machine's), shows it.
    /// True when a dialog opened.
    #[allow(clippy::too_many_arguments)]
    pub fn served_secret_request(
        &mut self,
        id: u64,
        machine: &str,
        served: &str,
        request: Request,
        reply: Sender<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let found = self
            .agents(cx)
            .into_iter()
            .find(|(_, session)| session.read(cx).follows(machine, served));
        let Some((pane, session)) = found else {
            let _ = reply.send(error("no_session", NO_TAB_FOLLOWS));
            return false;
        };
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
        if self.pane_location(pane).is_none() {
            let _ = reply.send(error(
                "closed",
                "the conversation that asked isn't open in a tab of the window",
            ));
            return false;
        }
        // A screen over the window steps aside, kept as it is (an install
        // the welcome runs goes on) and back once no dialog waits. One the
        // user opened while another dialog waited goes on top of those
        // already aside, so it comes back first.
        if let Some(overlay) = self.overlay.take() {
            self.secret_parked.push(overlay);
        }
        // However the dialog ends (answered, its command gone, or its tab or
        // workspace closed, which releases the conversation), what stepped
        // aside for it can come back.
        cx.observe_release_in(&session, window, |this, _, window, cx| {
            this.restore_after_secret(window, cx)
        })
        .detach();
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
        self.restore_after_secret(window, cx);
    }

    /// Once no secret dialog is open and nothing is shown over the window,
    /// the last screen that stepped aside for one comes back. One the user
    /// opened meanwhile stays in front, and what stepped aside waits until
    /// it closes (`close_overlay`).
    pub(super) fn restore_after_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.secret_parked.is_empty()
            || self.overlay.is_some()
            || self
                .agents(cx)
                .iter()
                .any(|(_, session)| session.read(cx).has_secret_dialog())
        {
            return;
        }
        if let Some((overlay, subscription)) = self.secret_parked.pop() {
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
    use std::sync::mpsc::{Receiver, TryRecvError};
    #[cfg(unix)]
    use std::time::Duration;

    use gentle_core::secret::{Request, cancelled, confirmed};
    use gpui_kit::{Entity, EntityId, TestAppContext, WeakEntity};
    use serde_json::Value;

    use super::super::tab_panel::tests::{in_workspace, workspace_window};
    use super::{Overlay, PaneId, PaneKind, SavedPane, SessionView, Space, Workspace};

    const ASK: &str = r#"{"op":"ask","title":"Secret requested"}"#;
    const CONFIRM: &str = r#"{"op":"confirm","title":"Run","question":"Run it?",
        "defaultAnswer":"approve"}"#;

    /// A folder for the test's agents, removed when it ends.
    struct Root(std::path::PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("gs-secret-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            Root(root)
        }

        /// An agent pane in a folder that's gone, so it starts no backend.
        fn saved(&self) -> SavedPane {
            SavedPane {
                kind: PaneKind::Agent,
                cwd: self.0.join("gone"),
                path: None,
                session: None,
                title: None,
                served: None,
            }
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An agent in a tab of its own.
    fn agent_tab(
        ws: &mut Workspace,
        saved: &SavedPane,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Workspace>,
    ) -> (PaneId, Entity<SessionView>) {
        let pane = ws.restore_pane_in_space(0, saved, window, cx).unwrap();
        ws.push_pane_tab(pane, window, cx);
        (pane, ws.panes[&pane].session.clone().unwrap())
    }

    /// Show `json` over `session` as request `id`; its answer arrives on the
    /// receiver.
    fn ask(
        ws: &mut Workspace,
        id: u64,
        (pane, session): &(PaneId, Entity<SessionView>),
        json: &str,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Workspace>,
    ) -> Receiver<Value> {
        let (reply, answers) = std::sync::mpsc::channel();
        let request = Request::parse(json).unwrap();
        assert!(ws.show_secret(id, *pane, session.clone(), request, reply, window, cx));
        answers
    }

    /// The docs screen shown over the window, if it is the one.
    fn docs_shown(ws: &Workspace) -> Option<EntityId> {
        match &ws.overlay {
            Some((Overlay::Docs(view), _)) => Some(view.entity_id()),
            _ => None,
        }
    }

    fn open_docs(
        ws: &mut Workspace,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Workspace>,
    ) -> EntityId {
        ws.open_docs(window, cx);
        docs_shown(ws).expect("the docs screen is open")
    }

    /// L7.5/L8/R3-002/R4-001: a screen over the window (here the docs; the
    /// first-run welcome in L8) steps aside for a secret dialog, kept as it
    /// was, and comes back however the dialog ends: answered, cancelled, its
    /// command gone, or its tab closed. A conversation no tab shows answers
    /// `closed` instead of waiting for a dialog nobody can see.
    #[gpui::test]
    fn the_screen_that_stepped_aside_comes_back_however_the_dialog_ends(cx: &mut TestAppContext) {
        let _count = crate::platform::instance::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new("front");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);

        type End = fn(
            &mut Workspace,
            &(PaneId, Entity<SessionView>),
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<Workspace>,
        );
        let ends: [(&str, End, Option<Value>); 4] = [
            // The submit key: a confirm's default answer.
            (
                "answered",
                |_, (_, session), window, cx| {
                    session.update(cx, |s, cx| s.submit_secret(false, window, cx))
                },
                Some(confirmed(true)),
            ),
            (
                "cancelled",
                |_, (_, session), window, cx| {
                    session.update(cx, |s, cx| s.cancel_secret(window, cx))
                },
                Some(cancelled()),
            ),
            // `Incoming::SecretGone`: the command was killed.
            (
                "gone",
                |ws, _, window, cx| ws.secret_gone(1, window, cx),
                None,
            ),
            // "Close anyway" on the tab of a conversation waiting on you.
            (
                "tab closed",
                |ws, (pane, _), window, cx| ws.close_pane_now(*pane, window, cx),
                Some(cancelled()),
            ),
        ];
        for (name, end, answer) in ends {
            let (agent, docs, answers) = in_workspace(cx, window, &ws, |ws, window, cx| {
                let agent = agent_tab(ws, &saved, window, cx);
                let docs = open_docs(ws, window, cx);
                let answers = ask(ws, 1, &agent, CONFIRM, window, cx);
                assert!(ws.overlay.is_none(), "{name}: the screen stepped aside");
                // Only the workspace holds the conversation, so closing its
                // tab releases it.
                ((agent.0, agent.1.downgrade()), docs, answers)
            });
            cx.run_until_parked();
            let held = |agent: &(PaneId, WeakEntity<SessionView>)| {
                (
                    agent.0,
                    agent.1.upgrade().expect("the conversation is open"),
                )
            };
            in_workspace(cx, window, &ws, |ws, _, cx| {
                assert!(ws.overlay.is_none(), "{name}: it stays aside while asked");
                assert!(held(&agent).1.read(cx).has_secret_dialog());
            });
            in_workspace(cx, window, &ws, |ws, window, cx| {
                end(ws, &held(&agent), window, cx)
            });
            cx.run_until_parked();
            in_workspace(cx, window, &ws, |ws, _, _| {
                assert_eq!(
                    docs_shown(ws),
                    Some(docs),
                    "{name}: the same screen is back"
                );
                assert!(ws.secret_parked.is_empty(), "{name}");
            });
            match answer {
                Some(answer) => assert_eq!(answers.try_recv().unwrap(), answer, "{name}"),
                None => assert_eq!(
                    answers.try_recv(),
                    Err(TryRecvError::Disconnected),
                    "{name}"
                ),
            }
            in_workspace(cx, window, &ws, |ws, window, cx| {
                ws.close_overlay(window, cx)
            });
            cx.run_until_parked();
        }

        // An agent no tab holds can't show what it asks.
        in_workspace(cx, window, &ws, |ws, window, cx| {
            open_docs(ws, window, cx);
            let hidden = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            let unseen = ws.panes[&hidden].session.clone().unwrap();
            let (reply, answers) = std::sync::mpsc::channel();
            let request = Request::parse(ASK).unwrap();
            assert!(!ws.show_secret(2, hidden, unseen.clone(), request, reply, window, cx));
            assert_eq!(answers.try_recv().unwrap()["error"]["kind"], "closed");
            assert!(!unseen.read(cx).has_secret_dialog());
            assert!(ws.overlay.is_some(), "nothing stepped aside for it");
        });
    }

    #[cfg(unix)]
    const CAPABILITIES: &str = r#"{"op":"capabilities"}"#;

    /// What `secret_request` answers request `id` (`json`) from a command
    /// whose process and ancestors are `ancestors`, and whether a dialog
    /// opened; `None` when it waits on the dialog.
    #[cfg(unix)]
    fn requested(
        ws: &mut Workspace,
        id: u64,
        ancestors: &[u32],
        json: &str,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Workspace>,
    ) -> (Option<Value>, bool) {
        let (reply, answers) = std::sync::mpsc::channel();
        let request = Request::parse(json).unwrap();
        let opened = ws.secret_request(id, ancestors, request, reply, window, cx);
        (answers.try_recv().ok(), opened)
    }

    /// The server's snapshot of session `id`, naming its agent's `pid` as
    /// the server tells this machine's clients (`None`: an older server).
    #[cfg(unix)]
    fn snapshot(id: &str, pid: Option<u32>) -> Value {
        pi_rpc::remote::relay::snapshot(
            id,
            serde_json::json!([]),
            serde_json::json!({}),
            vec![],
            pid,
        )
    }

    /// An agent tab whose agent runs in this machine's server (`Link::Remote`
    /// to session "s"), as local tabs do; the returned session plays the
    /// server, the socket keeps its connection open.
    #[cfg(unix)]
    fn served_tab(
        ws: &mut Workspace,
        saved: &SavedPane,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Workspace>,
    ) -> (
        (PaneId, Entity<SessionView>),
        std::sync::Arc<pi_rpc::remote::RemoteSession>,
        std::os::unix::net::UnixStream,
    ) {
        let agent = agent_tab(ws, saved, window, cx);
        let (server, socket) = agent.1.update(cx, |s, cx| {
            s.follow_served(Some("s".into()));
            s.follow_stand_in("s", window, cx)
        });
        (agent, server, socket)
    }

    /// T8 R1: a `gentle-secret` run under the agent of a tab served by this
    /// machine's server (its process isn't the app's child, but the server
    /// says its pid) opens the dialog in that tab, not `no_session`.
    #[cfg(unix)]
    #[gpui::test]
    fn a_command_under_a_served_tabs_agent_opens_its_dialog_there(cx: &mut TestAppContext) {
        let _count = crate::platform::instance::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new("served");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);
        let (agent, _server, _socket) = in_workspace(cx, window, &ws, |ws, window, cx| {
            let (agent, server, socket) = served_tab(ws, &saved, window, cx);
            server.deliver(&snapshot("s", Some(4242)));
            (agent, server, socket)
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            // The command, under a shell under the agent.
            let (answer, opened) = requested(ws, 1, &[7001, 7000, 4242, 1], ASK, window, cx);
            assert_eq!(answer, None, "it waits on the dialog");
            assert!(opened);
            assert!(agent.1.read(cx).has_secret_dialog());
            agent.1.update(cx, |s, cx| s.cancel_secret(window, cx));
        });
    }

    /// T10a A6: a request this machine's server routes by the asking
    /// agent's token opens #517's dialog in the tab following that session
    /// (no process tree read), answers through the reply it came with, and
    /// a session no tab follows here answers `no_session`, nothing opened.
    #[cfg(unix)]
    #[gpui::test]
    fn a_request_routed_by_its_server_opens_in_the_tab_of_its_session(cx: &mut TestAppContext) {
        let _count = crate::platform::instance::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new("routed");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);
        let (plain, served, _server, _socket) = in_workspace(cx, window, &ws, |ws, window, cx| {
            let plain = agent_tab(ws, &saved, window, cx);
            let (served, server, socket) = served_tab(ws, &saved, window, cx);
            (plain, served, server, socket)
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            let routed = |ws: &mut Workspace,
                          id: u64,
                          session: &str,
                          json: &str,
                          window: &mut gpui_kit::Window,
                          cx: &mut gpui_kit::Context<Workspace>| {
                let (reply, answers) = std::sync::mpsc::channel();
                let request = Request::parse(json).unwrap();
                let machine = gentle_core::remote_machines::THIS_MACHINE;
                let opened =
                    ws.served_secret_request(id, machine, session, request, reply, window, cx);
                (opened, answers)
            };
            let (opened, answers) = routed(ws, 1, "elsewhere", ASK, window, cx);
            assert!(!opened);
            // C08 R4-002: said as it is on this path (no process tree was
            // read); the server takes it as this app declining.
            assert_eq!(
                answers.try_recv().unwrap(),
                gentle_core::secret::error("no_session", super::NO_TAB_FOLLOWS)
            );
            assert_eq!(
                super::NO_TAB_FOLLOWS,
                "no tab of this Gentle Shell app follows the session that asked"
            );
            // The same session id on another machine isn't this tab's.
            let (reply, answers) = std::sync::mpsc::channel();
            let request = Request::parse(ASK).unwrap();
            let opened =
                ws.served_secret_request(4, "SHA256:studio", "s", request, reply, window, cx);
            assert!(!opened);
            assert_eq!(answers.try_recv().unwrap()["error"]["kind"], "no_session");

            let (opened, answers) = routed(ws, 2, "s", CAPABILITIES, window, cx);
            assert!(!opened);
            assert_eq!(
                answers.try_recv().unwrap(),
                gentle_core::secret::capabilities()
            );

            let (opened, answers) = routed(ws, 3, "s", ASK, window, cx);
            assert!(opened);
            assert!(served.1.read(cx).has_secret_dialog());
            assert!(!plain.1.read(cx).has_secret_dialog());
            assert_eq!(answers.try_recv(), Err(TryRecvError::Empty));
            served.1.update(cx, |s, cx| s.cancel_secret(window, cx));
            assert_eq!(answers.try_recv().unwrap(), cancelled());
        });
    }

    /// T10d D1: another machine's request opens #517's dialog in the tab
    /// following that machine's session, with the same guards (one dialog
    /// per conversation: `busy`), never in this machine's tab of a session
    /// with the same id, nor for a third machine; this machine's request
    /// still opens in its own tab.
    #[cfg(unix)]
    #[gpui::test]
    fn another_machines_secret_opens_in_the_tab_following_its_session(cx: &mut TestAppContext) {
        use gentle_core::remote_machines::THIS_MACHINE;
        use gpui_kit::AppContext as _;

        let _count = crate::platform::instance::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new("machine");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);
        let (here, there, _server, _socket) = in_workspace(cx, window, &ws, |ws, window, cx| {
            let (here, server, socket) = served_tab(ws, &saved, window, cx);
            let at = crate::features::remote::SessionRef {
                machine: "SHA256:studio".into(),
                machine_name: "studio".into(),
                session: "s".into(),
                title: "agent".into(),
            };
            let cwd = root.0.clone();
            let session = cx.new(|cx| SessionView::new_remote(cwd.clone(), at, window, cx));
            let pane = ws.agent_pane(session.clone(), cwd, None, window, cx);
            ws.push_pane_tab(pane, window, cx);
            (here, (pane, session), server, socket)
        });
        cx.run_until_parked();
        let (theirs, ours) = in_workspace(cx, window, &ws, |ws, window, cx| {
            let mut routed = |id: u64, machine: &str, json: &str| {
                let (reply, answers) = std::sync::mpsc::channel();
                let request = Request::parse(json).unwrap();
                let opened = ws.served_secret_request(id, machine, "s", request, reply, window, cx);
                (opened, answers)
            };
            let (opened, answers) = routed(1, "SHA256:laptop", ASK);
            assert!(!opened);
            assert_eq!(answers.try_recv().unwrap()["error"]["kind"], "no_session");

            let (opened, theirs) = routed(2, "SHA256:studio", ASK);
            assert!(opened);
            assert_eq!(theirs.try_recv(), Err(TryRecvError::Empty));
            let (opened, busy) = routed(3, "SHA256:studio", CONFIRM);
            assert!(!opened);
            assert_eq!(busy.try_recv().unwrap()["error"]["kind"], "busy");

            let (opened, ours) = routed(4, THIS_MACHINE, ASK);
            assert!(opened);
            assert_eq!(ours.try_recv(), Err(TryRecvError::Empty));
            (theirs, ours)
        });
        in_workspace(cx, window, &ws, |_, window, cx| {
            assert!(there.1.read(cx).has_secret_dialog());
            assert!(here.1.read(cx).has_secret_dialog());
            there.1.update(cx, |s, cx| s.cancel_secret(window, cx));
            assert!(!there.1.read(cx).has_secret_dialog());
            assert!(here.1.read(cx).has_secret_dialog(), "only that machine's");
            here.1.update(cx, |s, cx| s.cancel_secret(window, cx));
        });
        assert_eq!(theirs.try_recv().unwrap(), cancelled());
        assert_eq!(ours.try_recv().unwrap(), cancelled());
    }

    /// T8 R3: once the served tab's agent restarted (the server detaches the
    /// tab, which attaches again for the new agent's snapshot), commands
    /// under the new agent find the tab and the old agent's pid finds none.
    #[cfg(unix)]
    #[gpui::test]
    fn after_its_agent_restarts_only_the_new_agents_commands_find_the_tab(cx: &mut TestAppContext) {
        let root = Root::new("restart");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);
        let (_agent, server, _socket) = in_workspace(cx, window, &ws, |ws, window, cx| {
            served_tab(ws, &saved, window, cx)
        });
        server.deliver(&snapshot("s", Some(4242)));
        server.deliver(&pi_rpc::remote::relay::detached(
            "s",
            "the session's agent restarted",
        ));
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            let (answer, _) = requested(ws, 1, &[7000, 4242], CAPABILITIES, window, cx);
            assert_eq!(answer.unwrap()["error"]["kind"], "no_session");
        });
        server.deliver(&snapshot("s", Some(4343)));
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            let (answer, _) = requested(ws, 2, &[7000, 4343], CAPABILITIES, window, cx);
            assert_eq!(answer, Some(gentle_core::secret::capabilities()));
            let (answer, _) = requested(ws, 3, &[7000, 4242], CAPABILITIES, window, cx);
            assert_eq!(answer.unwrap()["error"]["kind"], "no_session");
        });
    }

    /// T8 R4: a served tab whose server is older than the agent's pid in its
    /// snapshot answers as before: `no_session`, nothing opened.
    #[cfg(unix)]
    #[gpui::test]
    fn a_served_tab_of_an_older_server_still_answers_no_session(cx: &mut TestAppContext) {
        let root = Root::new("older");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);
        let (agent, server, _socket) = in_workspace(cx, window, &ws, |ws, window, cx| {
            served_tab(ws, &saved, window, cx)
        });
        server.deliver(&snapshot("s", None));
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            for (id, json) in [(1, CAPABILITIES), (2, ASK)] {
                let (answer, opened) = requested(ws, id, &[7000, 4242, 1], json, window, cx);
                assert_eq!(answer.unwrap()["error"]["kind"], "no_session", "{json}");
                assert!(!opened);
            }
            assert!(!agent.1.read(cx).has_secret_dialog());
        });
    }

    /// T8 R6: a tab running its own agent (`Link::Local`, a WSL or command
    /// backend) still finds the commands under its process.
    #[cfg(unix)]
    #[gpui::test]
    fn a_tab_running_its_own_agent_still_finds_its_commands(cx: &mut TestAppContext) {
        let root = Root::new("own");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "cat >/dev/null".into()],
            cwd: root.0.clone(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        let agent = in_workspace(cx, window, &ws, |ws, window, cx| {
            let agent = agent_tab(ws, &saved, window, cx);
            agent
                .1
                .update(cx, |s, cx| s.start_stand_in(&spec, window, cx));
            agent
        });
        in_workspace(cx, window, &ws, |ws, window, cx| {
            let pid = agent.1.read(cx).process().unwrap().pid();
            let (answer, _) = requested(ws, 1, &[7000, pid], CAPABILITIES, window, cx);
            assert_eq!(answer, Some(gentle_core::secret::capabilities()));
            let (answer, _) = requested(ws, 2, &[7000, pid + 1], CAPABILITIES, window, cx);
            assert_eq!(answer.unwrap()["error"]["kind"], "no_session");
            agent
                .1
                .update(cx, |s, _| s.process().unwrap().shutdown(Duration::ZERO));
        });
    }

    /// R1-001/R4-002: no screen is ever dropped for a secret dialog. One the
    /// user opens while a dialog waits stays in front once it is answered,
    /// and the one that stepped aside comes back after it closes; a second
    /// dialog while a screen is already aside sets the shown one aside too.
    #[gpui::test]
    fn no_screen_is_lost_to_secret_dialogs(cx: &mut TestAppContext) {
        let _count = crate::platform::instance::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new("stack");
        let saved = root.saved();
        let space = Space::new("A".into(), root.0.clone());
        let (window, ws) = workspace_window(cx, vec![space], 0);

        // The user opens another screen while the dialog waits.
        let (first, newer, agent) = in_workspace(cx, window, &ws, |ws, window, cx| {
            let agent = agent_tab(ws, &saved, window, cx);
            let first = open_docs(ws, window, cx);
            let _answers = ask(ws, 1, &agent, CONFIRM, window, cx);
            let newer = open_docs(ws, window, cx);
            assert_ne!(first, newer);
            (first, newer, agent)
        });
        in_workspace(cx, window, &ws, |_, window, cx| {
            agent.1.update(cx, |s, cx| s.cancel_secret(window, cx))
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            assert_eq!(docs_shown(ws), Some(newer), "the user's newer screen stays");
            ws.close_overlay(window, cx);
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            assert_eq!(docs_shown(ws), Some(first), "then the one set aside");
            ws.close_overlay(window, cx);
        });
        cx.run_until_parked();

        // A second dialog (another conversation) while a screen is aside.
        let (first, second, a, b) = in_workspace(cx, window, &ws, |ws, window, cx| {
            let a = agent_tab(ws, &saved, window, cx);
            let b = agent_tab(ws, &saved, window, cx);
            let first = open_docs(ws, window, cx);
            let _a = ask(ws, 2, &a, CONFIRM, window, cx);
            let second = open_docs(ws, window, cx);
            let _b = ask(ws, 3, &b, CONFIRM, window, cx);
            assert!(ws.overlay.is_none(), "both screens stepped aside");
            (first, second, a, b)
        });
        in_workspace(cx, window, &ws, |_, window, cx| {
            a.1.update(cx, |s, cx| s.cancel_secret(window, cx))
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            assert!(ws.overlay.is_none(), "a dialog still waits");
            b.1.update(cx, |s, cx| s.cancel_secret(window, cx));
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, window, cx| {
            assert_eq!(docs_shown(ws), Some(second), "the last one aside first");
            ws.close_overlay(window, cx);
        });
        cx.run_until_parked();
        in_workspace(cx, window, &ws, |ws, _, _| {
            assert_eq!(docs_shown(ws), Some(first), "then the one before it");
        });
    }
}
