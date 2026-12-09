//! An agent splits the pane that shows its session (`gentle-pane split`,
//! issue #874): a terminal or another agent on the agent's own machine,
//! beside or below that pane wherever it is, without switching tabs or
//! moving focus. Its machine's server asks (`pane_request`, see
//! [`crate::features::remote::SplitPane`]); the answer says where the pane
//! opened, or why not.

use pi_rpc::remote::pane::{self, Direction, PaneSplit};

use super::*;
use crate::features::remote::{self, PaneAnswer};

impl Workspace {
    pub(super) fn on_split_pane(
        &mut self,
        action: &remote::SplitPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_for_agent(
            &action.machine,
            &action.session,
            &action.split,
            action.answer.clone(),
            window,
            cx,
        );
    }

    /// Split the pane that shows the session `session` of the machine whose
    /// key is `machine` as `split` asks, with a terminal or an agent on that
    /// machine; `answer` gets where it opened, or why not. With no pane of
    /// this window showing it, nothing is answered here: another window may
    /// show it, and the answer dropped by all says none does.
    pub(super) fn split_for_agent(
        &mut self,
        machine: &str,
        session: &str,
        split: &PaneSplit,
        answer: PaneAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.remote_session_pane(machine, session, cx) else {
            return;
        };
        let Some(cwd) = split.cwd.clone() else {
            answer.send(Err(remote::NO_FOLDER.into()));
            return;
        };
        let here = machine == gentle_core::remote_machines::THIS_MACHINE;
        let command = (!split.command.is_empty()).then(|| pane::command_line(&split.command));
        match (split.kind, here) {
            (pane::PaneKind::Terminal, true) => {
                let Some(new) = self.new_factory_pane(PaneKind::Terminal, cwd, window, cx) else {
                    answer.send(Err("Gentle Shell Desktop can't open a terminal here".into()));
                    return;
                };
                self.run_in(new, command, cx);
                answer.send(self.place_for_agent(target, new, split.direction, window, cx));
            }
            (pane::PaneKind::Agent, true) => {
                let new = self.new_agent_pane(cwd, None, None, false, window, cx);
                answer.send(self.place_for_agent(target, new, split.direction, window, cx));
            }
            (pane::PaneKind::Terminal, false) => {
                let cwd = cwd.to_string_lossy().into_owned();
                self.relay_terminal_for_agent(
                    machine, target, cwd, command, split, answer, window, cx,
                );
            }
            (pane::PaneKind::Agent, false) => {
                let cwd = cwd.to_string_lossy().into_owned();
                self.remote_agent_for_agent(machine, target, &cwd, split, answer, window, cx);
            }
        }
    }

    /// A terminal on the machine whose key is `machine`, in `cwd` there,
    /// running `command`, placed beside `target` once that machine opened
    /// it.
    #[allow(clippy::too_many_arguments)]
    fn relay_terminal_for_agent(
        &mut self,
        machine: &str,
        target: PaneId,
        cwd: String,
        command: Option<String>,
        split: &PaneSplit,
        answer: PaneAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::remote::StartTerminal;
        let Some(there) = remote::terminal_target(machine, cx) else {
            answer.send(Err(remote::NO_TERMINALS.into()));
            return;
        };
        let title: SharedString = format!(
            "{} · {}",
            there.0.name,
            language::text(cx, "workspace.pane_kind.terminal")
        )
        .into();
        let unavailable = language::text(cx, "workspace.machines.terminal_unavailable");
        let (rows, cols) = crate::features::terminal::INITIAL_GRID;
        let start = StartTerminal::Open { cwd, rows, cols };
        let (machine, direction) = (machine.to_string(), split.direction);
        cx.spawn_in(window, async move |this, cx| {
            let started = remote::start_terminal(there, start, unavailable, cx).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let connection = match started {
                    Ok(connection) => connection,
                    Err(why) => return answer.send(Err(format!("{why:#}"))),
                };
                remote::refresh_terminals(&machine, cx);
                // Its pane closed meanwhile: no shell left running there.
                if this.pane_location(target).is_none() {
                    let _ = connection.end();
                    return answer.send(Err(remote::NO_PANE.into()));
                }
                let new = this.relay_terminal_item(machine, title, connection, None, window, cx);
                this.run_in(new, command, cx);
                answer.send(this.place_for_agent(target, new, direction, window, cx));
            });
        })
        .detach();
    }

    /// A new agent session on the machine whose key is `machine`, in `cwd`
    /// there, placed beside `target` once that machine started it.
    #[allow(clippy::too_many_arguments)]
    fn remote_agent_for_agent(
        &mut self,
        machine: &str,
        target: PaneId,
        cwd: &str,
        split: &PaneSplit,
        answer: PaneAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = match remote::start_session(machine, cwd, cx) {
            Ok(started) => started,
            Err(why) => return answer.send(Err(why)),
        };
        let (machine, direction) = (machine.to_string(), split.direction);
        cx.spawn_in(window, async move |this, cx| {
            let started = started
                .recv()
                .await
                .unwrap_or_else(|_| Err("the machine's connection closed".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                let session = match started {
                    Ok(session) => session,
                    Err(why) => return answer.send(Err(why)),
                };
                let (Some((space, _)), Some(at)) = (
                    this.pane_location(target),
                    remote::session_ref(&machine, &session, cx),
                ) else {
                    return answer.send(Err(remote::NO_PANE.into()));
                };
                // Its tab's workspace folder, as a remote tab's.
                let root = this.spaces[space].root.clone();
                let view = cx.new(|cx| SessionView::new_remote(root.clone(), at, window, cx));
                let new = this.agent_pane(view, root, None, window, cx);
                answer.send(this.place_for_agent(target, new, direction, window, cx));
            });
        })
        .detach();
    }

    /// Type `command` and Enter in terminal pane `pane` once its shell is
    /// ready.
    fn run_in(&self, pane: PaneId, command: Option<String>, cx: &mut Context<Self>) {
        let terminal = self.panes.get(&pane).and_then(Pane::terminal_view);
        if let (Some(terminal), Some(command)) = (terminal, command) {
            terminal.update(cx, |terminal, cx| terminal.run_when_ready(&command, cx));
        }
    }

    /// Put built pane `new` beside `target`, in whichever tab holds it, as
    /// an agent asked (`direction`, else where it fits); with no room for
    /// both, a tab of its own in the same workspace. The shown tab and the
    /// focus stay as they are. The side tried, or why not (`target` is gone:
    /// `new` goes too).
    fn place_for_agent(
        &mut self,
        target: PaneId,
        new: PaneId,
        direction: Option<Direction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Direction, String> {
        let Some((space, tab)) = self.pane_location(target) else {
            self.panes.remove(&new);
            return Err(remote::NO_PANE.into());
        };
        let size = self.spaces[space].tabs[tab]
            .built_tree()
            .map(|tree| self.tree_pane_sizes(tree, window))
            .and_then(|sizes| sizes.into_iter().find(|(id, ..)| *id == target))
            .map(|(_, w, h)| (w, h));
        let (axis, fits) = agent_split(direction, size);
        if fits {
            if let Some(tree) = self.spaces[space].tabs[tab].built_tree_mut() {
                tree.insert(&target, new, axis, false);
            }
        } else {
            let id = self.alloc_id();
            self.spaces[space].tabs.push(Tab {
                id,
                pinned: false,
                state: TabState::Built {
                    zoomed: false,
                    tree: PaneTree::Leaf(new),
                    focused: new,
                },
            });
        }
        self.schedule_save(cx);
        cx.notify();
        Ok(direction_of(axis))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::pane::{Direction, PaneKind as Kind, PaneSplit};
    use pi_rpc::remote::relay::{self as wire, SessionInfo};
    use pi_rpc::remote::{Connection, Stream};
    use serde_json::{Value, json};

    use super::super::render::tests::drawn_workspace;
    use super::super::{PaneKind, PaneTree, Space, SplitAxis, Workspace};
    use crate::features::remote::{self, PaneAnswer, SavedMachine, SessionRef};
    use crate::features::session::{InertTestBackend, SessionView};
    use gentle_core::remote_machines::THIS_MACHINE;

    /// A folder for the test, removed after.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "gentle-agent-panes-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn relay_pair() -> (Connection, Connection) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        (
            Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
            Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
        )
    }

    /// The next message of `kind` the app sent to `peer`, skipping others,
    /// while the app's clock runs.
    fn next_of(cx: &mut VisualTestContext, peer: &Connection, kind: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        let incoming = peer.incoming();
        loop {
            cx.run_until_parked();
            while let Ok(record) = incoming.try_recv() {
                if record["type"] == kind {
                    return record;
                }
            }
            assert!(Instant::now() < deadline, "the app sent no {kind}");
            cx.executor().advance_clock(Duration::from_millis(100));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The answers the app sent to `peer` from now on, while its clock runs
    /// a while.
    fn answers_after(cx: &mut VisualTestContext, peer: &Connection) -> Vec<Value> {
        let incoming = peer.incoming();
        let mut answers = Vec::new();
        for _ in 0..20 {
            cx.run_until_parked();
            while let Ok(record) = incoming.try_recv() {
                if record["type"] == "pane_result" {
                    answers.push(record);
                }
            }
            cx.executor().advance_clock(Duration::from_millis(100));
            std::thread::sleep(Duration::from_millis(5));
        }
        answers
    }

    fn studio() -> SavedMachine {
        SavedMachine {
            name: "studio".into(),
            host: "127.0.0.1".into(),
            port: 1,
            fingerprint: "SHA256:studio".into(),
        }
    }

    /// A drawn workspace whose agents start nothing, with the machine
    /// `studio` connected after its server's `hello`, read as the app reads
    /// a machine; its server's end.
    fn with_studio(
        cx: &mut TestAppContext,
        dir: &Scratch,
        hello: &Value,
    ) -> (Entity<Workspace>, VisualTestContext, Connection) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let (follower, _unread) = relay_pair();
        let sessions = vec![SessionInfo::named("s1", "app")];
        cx.update(|_, cx| {
            remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
            remote::serve_machine(studio(), follower, hello, sessions, cx);
            cx.set_global(remote::TestTerminalConnections::default());
        });
        // A server with terminals has them listed once it connects.
        let terminals = hello["terminalSessions"] == true;
        let list = terminals.then(|| queue_terminal(&mut cx, hello));
        let (follower, server) = relay_pair();
        cx.update(|_, cx| remote::reconnect(&studio().fingerprint, Some(follower), hello, cx));
        if let Some(list) = list {
            next_of(&mut cx, &list, "terminal_list");
            list.send(&json!({"type":"terminals", "id":"list", "terminals":[]}))
                .unwrap();
        }
        (workspace, cx, server)
    }

    /// A terminal connection the next terminal request takes, and its relay end.
    fn queue_terminal(cx: &mut VisualTestContext, hello: &Value) -> Connection {
        let (desktop, relay) = relay_pair();
        cx.update(|_, cx| {
            cx.global_mut::<remote::TestTerminalConnections>()
                .0
                .push_back((desktop, hello.clone()));
        });
        relay
    }

    /// A tab following `studio`'s session `s1`; its pane.
    fn studio_tab(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> super::PaneId {
        let at = SessionRef {
            machine: studio().fingerprint,
            machine_name: "studio".into(),
            session: "s1".into(),
            title: "app".into(),
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                ws.focused_pane().unwrap()
            })
        })
    }

    fn split(kind: Kind, direction: Option<Direction>, cwd: &str, command: &[&str]) -> PaneSplit {
        PaneSplit {
            kind,
            direction,
            cwd: Some(cwd.into()),
            command: command.iter().map(|word| word.to_string()).collect(),
        }
    }

    /// Another machine's agent whose tab isn't the one shown asks for a
    /// terminal below it running a command: the terminal opens on that
    /// machine in the folder asked, below the agent in its own tab; the
    /// shown tab and the focus stay; the agent hears it opened below; and
    /// the command is typed and run once the shell is ready.
    #[gpui_kit::test]
    fn a_remote_agent_gets_a_terminal_there_below_its_hidden_pane_running_its_command(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("remote-terminal");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        let agent = studio_tab(&workspace, &mut cx);
        let (shown, focused) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let root = ws.root();
                ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
                (ws.space().unwrap().active, ws.focused_pane())
            })
        });
        assert_ne!(focused, Some(agent));

        let shell = queue_terminal(&mut cx, &hello);
        let asked = split(
            Kind::Terminal,
            Some(Direction::Down),
            "/home/me/app",
            &["cargo", "test"],
        );
        server
            .send(&wire::pane_request("p1", "s1", &asked))
            .unwrap();
        assert_eq!(
            next_of(&mut cx, &shell, "terminal_open"),
            json!({"type":"terminal_open", "id":"open", "cwd":"/home/me/app", "rows":24, "cols":80})
        );
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        assert_eq!(
            next_of(&mut cx, &server, "pane_result"),
            json!({"type":"pane_result", "id":"p1", "direction":"down"})
        );
        workspace.read_with(&cx, |ws, cx| {
            let (new, _) = ws
                .relay_terminal_pane(&studio().fingerprint, "t1", cx)
                .unwrap();
            let (space, tab) = ws.pane_location(agent).unwrap();
            assert_eq!(
                ws.spaces[space].tabs[tab].built_tree(),
                Some(&PaneTree::Split {
                    axis: SplitAxis::Vertical,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Leaf(agent)),
                    second: Box::new(PaneTree::Leaf(new)),
                })
            );
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            assert_eq!(ws.space().unwrap().active, shown, "switched tabs");
            assert_eq!(ws.focused_pane(), focused, "moved the focus");
        });

        shell
            .send(&json!({"type":"terminal_output", "terminal":"t1",
                "data": STANDARD.encode(b"me@studio app $ ")}))
            .unwrap();
        let typed = next_of(&mut cx, &shell, "terminal_input");
        assert_eq!(typed["terminal"], "t1");
        assert_eq!(typed["data"], STANDARD.encode(b"cargo test\r"));
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
    }

    /// A request no pane shows, one that can't be read, one without a
    /// folder, and a terminal on a machine whose server opens none: each
    /// is answered once, why, and nothing opens.
    #[gpui_kit::test]
    fn a_request_nothing_here_can_split_is_answered_why_once(cx: &mut TestAppContext) {
        let dir = Scratch::new("refused");
        let hello = json!({"type":"hello", "version":1});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx);
        let panes = workspace.read_with(&cx, |ws, _| ws.panes.len());
        let cases = [
            (
                "p1",
                "s9",
                json!({"kind":"terminal", "cwd":"/w"}),
                remote::NO_PANE,
            ),
            (
                "p2",
                "s1",
                json!({"kind":"window", "cwd":"/w"}),
                "the pane request couldn't be read",
            ),
            ("p3", "s1", json!({"kind":"agent"}), remote::NO_FOLDER),
            (
                "p4",
                "s1",
                json!({"kind":"terminal", "cwd":"/w"}),
                remote::NO_TERMINALS,
            ),
        ];
        for (id, session, split, why) in cases {
            server
                .send(&json!({"type":"pane_request", "id":id, "session":session, "split":split}))
                .unwrap();
            assert_eq!(
                next_of(&mut cx, &server, "pane_result"),
                json!({"type":"pane_result", "id":id, "error":why}),
                "{id}"
            );
        }
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.panes.len(), panes));
    }

    /// This machine's agent gets a terminal and another agent here, in the
    /// folder asked: beside it where it has room when no side is asked,
    /// below when asked; with no room below, a tab of its own that isn't
    /// shown. The shown tab and the focus stay on the agent.
    #[gpui_kit::test]
    fn this_machines_agent_gets_panes_here_beside_below_or_in_a_tab_of_their_own(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("here");
        cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let (desktop, server) = relay_pair();
        let desktop = Arc::new(desktop);
        let agent = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let view =
                    cx.new(|cx| SessionView::new_served(dir.0.clone(), "s1".into(), window, cx));
                let agent = ws.agent_pane(view, dir.0.clone(), None, window, cx);
                ws.push_pane_tab(agent, window, cx);
                agent
            })
        });
        let folder = dir.0.join("sub");
        let ask = |id: &str, asked: PaneSplit, cx: &mut VisualTestContext| {
            let answer = PaneAnswer::new(desktop.clone(), id);
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.split_for_agent(THIS_MACHINE, "s1", &asked, answer, window, cx)
                })
            });
            let answered = next_of(cx, &server, "pane_result");
            assert_eq!(answered["id"], id);
            answered["direction"].clone()
        };
        let cwd = folder.to_str().unwrap();
        assert_eq!(
            ask("p1", split(Kind::Terminal, None, cwd, &[]), &mut cx),
            "right"
        );
        assert_eq!(
            ask(
                "p2",
                split(Kind::Agent, Some(Direction::Down), cwd, &[]),
                &mut cx
            ),
            "down"
        );
        assert_eq!(
            ask(
                "p3",
                split(Kind::Terminal, Some(Direction::Down), cwd, &[]),
                &mut cx
            ),
            "down"
        );
        workspace.read_with(&cx, |ws, cx| {
            let space = ws.space().unwrap();
            assert_eq!(space.tabs.len(), 2);
            assert_eq!(space.active, 0, "switched tabs");
            assert_eq!(ws.focused_pane(), Some(agent), "moved the focus");
            let leaves = space.tabs[0].leaves();
            let [_, below, beside] = leaves[..] else {
                panic!("{leaves:?}");
            };
            let leaf = |id| Box::new(PaneTree::Leaf(id));
            assert_eq!(
                space.tabs[0].built_tree(),
                Some(&PaneTree::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Split {
                        axis: SplitAxis::Vertical,
                        ratio: 0.5,
                        first: leaf(agent),
                        second: leaf(below),
                    }),
                    second: leaf(beside),
                })
            );
            assert_eq!(ws.panes[&beside].item.kind, PaneKind::Terminal);
            assert_eq!(ws.panes[&beside].cwd, folder);
            let new_agent = ws.panes[&below].session.as_ref().unwrap().read(cx);
            assert_eq!(new_agent.cwd(), &folder);
            let [own] = space.tabs[1].leaves()[..] else {
                panic!("not a tab of its own");
            };
            assert_eq!(ws.panes[&own].item.kind, PaneKind::Terminal);
            assert_eq!(ws.panes[&own].cwd, folder);
        });
    }
}
