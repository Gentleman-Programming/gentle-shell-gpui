//! Every session the app knows, in one list: what the Command center counts,
//! orders and maps, and how each one opens.

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Instant;

use gentle_core::command_center::{SessionEntry, SessionState, session_state};
use gentle_core::remote_machines::{THIS_MACHINE, Tone};
use pi_rpc::remote::relay::SessionInfo;

use super::*;
use crate::features::remote;
use crate::features::session::command_center::SubagentState;

/// How a session of [`Workspace::all_sessions`] opens. Once its tab is
/// built, a [`Self::Saved`] session is a [`Self::Pane`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SessionKey {
    /// It runs in this pane.
    Pane(PaneId),
    /// It is the pane at `leaf` of the tab `tab`, not built yet.
    Saved { tab: usize, leaf: usize },
    /// No tab has it: `session` on the machine whose key is `machine`.
    Detached { machine: String, session: String },
}

impl Workspace {
    /// Every session the app knows, each one once: those of the agent tabs,
    /// built or not, in every workspace, then those the servers of this
    /// computer and of the connected machines list and no tab has. A built
    /// one's state is its session's, and any other's what its server listed.
    /// Reading them starts, wakes and asks nothing.
    pub(super) fn all_sessions(&self, cx: &App) -> Vec<SessionEntry<SessionKey>> {
        let mut entries = Vec::new();
        // The server sessions already listed, by machine and id.
        let mut held = HashSet::new();
        for space in &self.spaces {
            for tab in &space.tabs {
                match &tab.state {
                    TabState::Built { tree, .. } => entries.extend(
                        tree.leaves()
                            .into_iter()
                            .filter_map(|id| self.built_session(id, space, &mut held, cx)),
                    ),
                    TabState::Unbuilt(saved) => {
                        for (leaf, pane) in saved.layout.leaves().into_iter().enumerate() {
                            let served = pane.served.clone();
                            if pane.kind != PaneKind::Agent
                                || served.is_some_and(|id| !held.insert((THIS_MACHINE.into(), id)))
                            {
                                continue;
                            }
                            let (state, asked_at) = saved_state(&pane, cx);
                            entries.push(SessionEntry {
                                key: SessionKey::Saved { tab: tab.id, leaf },
                                title: sidebars::saved_title(&pane, cx).to_string(),
                                machine: None,
                                workspace: space.name.clone(),
                                state,
                                running_subagents: 0,
                                subagents: 0,
                                asked_at,
                            });
                        }
                    }
                }
            }
        }
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        for machine in machines {
            if machine.state != remote::MachineState::Connected {
                continue;
            }
            for info in &machine.sessions {
                let owner = machine.saved.fingerprint.clone();
                if !held.insert((owner.clone(), info.id.clone())) {
                    continue;
                }
                let here = machine.saved.is_this_machine();
                let workspace = if here {
                    self.workspace_holding(info.cwd.as_deref())
                        .map(|index| self.spaces[index].name.clone())
                } else {
                    self.machine_session_place(machine, info, cx)
                };
                let (state, asked_at) = listed_state(machine, info);
                entries.push(SessionEntry {
                    key: SessionKey::Detached {
                        machine: owner,
                        session: info.id.clone(),
                    },
                    title: info.title.clone(),
                    machine: (!here).then(|| machine.saved.name.clone()),
                    workspace: workspace.unwrap_or_else(|| other_folders(cx)),
                    state,
                    running_subagents: 0,
                    subagents: 0,
                    asked_at,
                });
            }
        }
        entries
    }

    /// The session of pane `id` (a canvas's is the one floating in it),
    /// unless it runs none or `held` has it.
    fn built_session(
        &self,
        id: PaneId,
        space: &Space,
        held: &mut HashSet<(String, String)>,
        cx: &App,
    ) -> Option<SessionEntry<SessionKey>> {
        let pane = self.panes.get(&id)?;
        let agent = self.pane_agent(id, cx)?;
        let session = agent.read(cx);
        let served = session.served().map(|id| (THIS_MACHINE, id));
        let at = session.remote_session();
        let follows = at.map(|at| (at.machine.as_str(), at.session.as_str()));
        if let Some((machine, id)) = served.or(follows)
            && !held.insert((machine.to_owned(), id.to_owned()))
        {
            return None;
        }
        // Another machine's session lists under that machine, not here.
        let away = at.filter(|at| at.machine != THIS_MACHINE);
        let question = session.question();
        let subagents = session.subagents();
        let running = subagents
            .iter()
            .filter(|helper| helper.state == SubagentState::Running)
            .count();
        Some(SessionEntry {
            key: SessionKey::Pane(id),
            title: away.map_or_else(|| pane.title.to_string(), |at| at.title.clone()),
            machine: away.map(|at| at.machine_name.clone()),
            workspace: match away {
                Some(at) => remote::get(cx)
                    .and_then(|state| {
                        let mut machines = state.machines().iter();
                        let machine = machines.find(|m| m.saved.fingerprint == at.machine)?;
                        let info = machine.sessions.iter().find(|s| s.id == at.session)?;
                        self.machine_session_place(machine, info, cx)
                    })
                    .unwrap_or_else(|| other_folders(cx)),
                None => space.name.clone(),
            },
            state: session_state(
                question.is_some(),
                session.is_running(),
                session.own_agent_failed() || session.listed_failed(cx),
                pane.done_unseen,
                session.listed_asleep(cx),
            ),
            running_subagents: running,
            subagents: subagents.len(),
            asked_at: question.map(|question| unix_ms(question.arrived)),
        })
    }

    /// Show the session `key` names: the tab that has it, else a new one
    /// that follows it. Nothing happens when it is gone.
    pub(super) fn open_by_key(
        &mut self,
        key: &SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            SessionKey::Pane(pane) => self.reveal_pane(*pane, window, cx),
            SessionKey::Saved { tab, leaf } => {
                let mut tabs = self.spaces.iter_mut().flat_map(|space| &mut space.tabs);
                if let Some(TabState::Unbuilt(saved)) = tabs
                    .find(|found| found.id == *tab)
                    .map(|found| &mut found.state)
                {
                    saved.focused = *leaf;
                }
                self.go_to_tab(*tab, window, cx);
            }
            SessionKey::Detached { machine, session } => {
                let at = remote::get(cx).and_then(|state| {
                    let mut machines = state.machines().iter();
                    let machine = machines.find(|m| m.saved.fingerprint == *machine)?;
                    let info = machine.sessions.iter().find(|s| s.id == *session)?;
                    Some(remote::SessionRef {
                        machine: machine.saved.fingerprint.clone(),
                        machine_name: machine.saved.name.clone(),
                        session: info.id.clone(),
                        title: info.title.clone(),
                    })
                });
                if let Some(at) = at {
                    self.on_open_remote_session(&remote::OpenSession(at), window, cx);
                }
            }
        }
    }
}

/// Where a session runs when no workspace holds its folder, as the sidebar
/// says it.
fn other_folders(cx: &App) -> String {
    language::text(cx, "workspace.sidebar.other_folders")
}

/// What the session of `pane`, saved in a tab not built yet, does and since
/// when it asks, as this computer's server last listed it.
fn saved_state(pane: &SavedPane, cx: &App) -> (SessionState, Option<u64>) {
    let listed = pane.served.as_deref().and_then(|id| {
        let mut machines = remote::get(cx)?.machines().iter();
        let machine = machines.find(|machine| machine.saved.is_this_machine())?;
        let info = machine.sessions.iter().find(|info| info.id == id)?;
        Some(listed_state(machine, info))
    });
    listed.unwrap_or((SessionState::Idle, None))
}

/// Whether the session of `pane`, in a tab not built yet, waits for the user.
pub(super) fn saved_needs_you(pane: &SavedPane, cx: &App) -> bool {
    saved_state(pane, cx).0 == SessionState::NeedsYou
}

/// What `machine` lists its session `info` as doing, and since when it asks.
/// Out of reach, nothing it listed counts as going on.
fn listed_state(machine: &remote::Machine, info: &SessionInfo) -> (SessionState, Option<u64>) {
    let state = match machine.status(info).map(|status| status.tone) {
        Some(Tone::Waiting) => SessionState::NeedsYou,
        Some(Tone::Error) => SessionState::Failed,
        Some(Tone::Working) => SessionState::Working,
        Some(Tone::Asleep) => SessionState::Asleep,
        Some(Tone::Quiet) | None => SessionState::Idle,
    };
    let asks = state == SessionState::NeedsYou;
    (state, info.since.filter(|_| asks))
}

/// `at` in Unix milliseconds, as the servers say when a question came. The
/// same instant is always the same number: the clocks are compared once.
fn unix_ms(at: Instant) -> u64 {
    static START: OnceLock<(Instant, u64)> = OnceLock::new();
    let (start, ms) = *START.get_or_init(|| {
        (
            Instant::now(),
            crate::features::usage::now_ms().max(0) as u64,
        )
    });
    let after = at.saturating_duration_since(start).as_millis() as u64;
    let before = start.saturating_duration_since(at).as_millis() as u64;
    (ms + after).saturating_sub(before)
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gentle_core::command_center::SessionState;
    use gentle_core::remote_machines::{SshAddress, THIS_MACHINE};
    use gentle_core::tab_attention::TabStatus;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::{self, Activity, SessionInfo};
    use pi_rpc::remote::{Connection, Stream, plain};

    use super::super::command_center::tests::{
        act, at_home, change_saved, entry, launched, restored,
    };
    use super::super::{SessionEvent, Workspace, language};
    use super::SessionKey;
    use crate::features::remote::{self, SavedMachine};
    use crate::features::session::InertTestBackend;

    fn pair() -> (Connection, Connection) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        (
            Connection::plain(Stream::Unix(ours), "server".into()).unwrap(),
            Connection::plain(Stream::Unix(theirs), "app".into()).unwrap(),
        )
    }

    fn listed(id: &str, activity: Activity, cwd: Option<&str>) -> SessionInfo {
        SessionInfo {
            activity: Some(activity),
            since: Some(7),
            cwd: cwd.map(str::to_owned),
            ..SessionInfo::named(id, id)
        }
    }

    /// This computer's server lists `here` and the machine `box`'s lists
    /// `there`. The connections are the servers' ends.
    fn serve(
        here: Vec<SessionInfo>,
        there: Vec<SessionInfo>,
        cx: &mut VisualTestContext,
    ) -> (crate::TestDir, SavedMachine, [Connection; 2]) {
        // The connections read on their own threads.
        cx.executor().allow_parking();
        let dir = crate::TestDir::new();
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let ((ours, first), (theirs, second)) = (pair(), pair());
        cx.update(|_, cx| {
            let (store, home) = (dir.0.join("settings.json"), dir.0.join("remote"));
            remote::load(Some(store), Some(home), false, cx);
            remote::serve_machine(saved.clone(), theirs, &plain::hello(), there, cx);
            remote::serve_this_machine(ours, here, cx);
        });
        (dir, saved, [first, second])
    }

    fn temp() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    /// S1, L15: the tabs not built yet, and the sessions the servers list
    /// without a tab, here and on another machine, count too, each session
    /// once. Reading them starts nothing and asks nobody.
    #[gpui_kit::test]
    fn every_known_session_is_listed_once_and_counts(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        let asleep = SessionInfo {
            hibernated: true,
            ..listed("off", Activity::Idle, Some("/srv/app"))
        };
        let inside = temp();
        let (_dir, other_machine, servers) = serve(
            vec![
                listed("asks", Activity::Waiting, Some(&inside)),
                listed("quiet", Activity::Idle, Some(&inside)),
                listed("loose", Activity::Waiting, Some(&inside)),
                listed("elsewhere", Activity::Working, Some("/no/workspace")),
            ],
            vec![listed("far", Activity::Waiting, None), asleep],
            &mut cx,
        );
        act(&workspace, &mut cx, |ws, _, cx| {
            change_saved(ws, 11, |pane| pane.served = Some("asks".into()));
            change_saved(ws, 12, |pane| pane.served = Some("quiet".into()));
            cx.notify();
        });

        let tab = |tab| SessionKey::Saved { tab, leaf: 0 };
        let detached = |machine: &str, session: &str| SessionKey::Detached {
            machine: machine.into(),
            session: session.into(),
        };
        let there = other_machine.fingerprint.as_str();
        workspace.read_with(&cx, |ws, cx| {
            use SessionState::{Asleep, Idle, NeedsYou, Working};
            let other = language::text(cx, "workspace.sidebar.other_folders");
            let on_box = Some(other_machine.name.clone());
            let found: Vec<_> = ws
                .all_sessions(cx)
                .into_iter()
                .map(|e| (e.key, e.machine, e.workspace, e.state, e.asked_at))
                .collect();
            let (a, b): (String, String) = ("A".into(), "B".into());
            assert_eq!(
                found,
                [
                    (tab(11), None, a.clone(), NeedsYou, Some(7)),
                    (tab(12), None, a.clone(), Idle, None),
                    (tab(21), None, b, Idle, None),
                    (detached(THIS_MACHINE, "loose"), None, a, NeedsYou, Some(7)),
                    (
                        detached(THIS_MACHINE, "elsewhere"),
                        None,
                        other.clone(),
                        Working,
                        None
                    ),
                    (
                        detached(there, "far"),
                        on_box.clone(),
                        other,
                        NeedsYou,
                        Some(7)
                    ),
                    (detached(there, "off"), on_box, "app".into(), Asleep, None),
                ]
            );
            assert_eq!(ws.sessions_needing_you(cx), 3);
            // Its tab's dot says it, in every presentation, and its workspace.
            for tab in ws.sidebar_tabs(0, cx) {
                assert_eq!(tab.needs_you, tab.id == 11, "tab {}", tab.id);
            }
            let strip = |tab: usize| ws.strip_status(&ws.spaces[0].tabs[tab], cx);
            assert_eq!((strip(0), strip(1)), (Some(TabStatus::NeedsYou), None));
            assert_eq!(ws.space_activity(&ws.spaces[0], cx).needs_you, 1);
        });
        assert_eq!(entry(&mut cx).0, "Command center · 3 sessions need you");
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
        for server in &servers {
            assert!(server.incoming().try_recv().is_err(), "asked a server");
        }

        // Built, it counts by what its session asks: nothing.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.ensure_tab_built(0, 0, window, cx)
        });
        workspace.read_with(&cx, |ws, cx| {
            let found = ws.all_sessions(cx);
            assert_eq!(found.len(), 7, "still once");
            assert!(matches!(found[0].key, SessionKey::Pane(_)));
            assert_eq!(ws.sessions_needing_you(cx), 2);
        });
    }

    /// The count follows what a server lists while the Command center shows.
    /// A machine out of reach says nothing about now.
    #[gpui_kit::test]
    fn the_count_follows_what_a_server_lists(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let (_dir, other_machine, _servers) = serve(Vec::new(), Vec::new(), &mut cx);
        let until = |wanted: usize, cx: &mut VisualTestContext| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while workspace.read_with(cx, |ws, cx| ws.sessions_needing_you(cx)) != wanted {
                assert!(Instant::now() < deadline, "never {wanted}");
                std::thread::sleep(Duration::from_millis(5));
                cx.run_until_parked();
            }
        };
        let machine = other_machine.fingerprint.as_str();
        let (app, server) = pair();
        cx.update(|_, cx| remote::reconnect(machine, Some(app), &plain::hello(), cx));
        let waiting = [listed("far", Activity::Waiting, None)];
        server.send(&relay::sessions(&waiting)).unwrap();
        until(1, &mut cx);
        assert_eq!(entry(&mut cx).0, "Command center · 1 session needs you");
        cx.update(|_, cx| remote::reconnect(machine, None, &plain::hello(), cx));
        until(0, &mut cx);
    }

    /// Each key opens its session: the tab that has it, or a tab following
    /// the one no tab has.
    #[gpui_kit::test]
    fn each_session_opens_by_its_key(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let here = vec![listed("loose", Activity::Idle, Some(&temp()))];
        let (_dir, ..) = serve(here, Vec::new(), &mut cx);
        let keys = workspace.read_with(&cx, |ws, cx| {
            let found = ws.all_sessions(cx).into_iter();
            found.map(|entry| entry.key).collect::<Vec<_>>()
        });
        assert_eq!(keys.len(), 4);
        let mut open = |key: &SessionKey| {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.show_command_center(window, cx);
                ws.open_by_key(key, window, cx);
            });
            assert!(!at_home(&workspace, &mut cx), "{key:?}");
            workspace.read_with(&cx, |ws, cx| {
                let session = ws.active_session().unwrap();
                (
                    ws.tab().unwrap().id,
                    ws.focused_pane().unwrap(),
                    session.read(cx).served().map(str::to_owned),
                )
            })
        };
        let (tab, pane, _) = open(&keys[0]);
        assert_eq!(tab, 11);
        assert_eq!(open(&keys[2]).0, 21, "in another workspace");
        assert_eq!(open(&keys[3]).2.as_deref(), Some("loose"));
        assert_eq!(open(&SessionKey::Pane(pane)).1, pane);
    }

    /// Whatever a session tells the window draws the count again: a question
    /// only the terminal can answer changes nothing else in the chrome.
    #[gpui_kit::test]
    fn a_session_that_changes_draws_the_count_again(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let session = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
        let told = Rc::new(Cell::new(0));
        let seen = told.clone();
        let _watch = cx.update(|_, cx| {
            cx.observe(&workspace, move |_: Entity<Workspace>, _| {
                seen.set(seen.get() + 1)
            })
        });
        session.update(&mut cx, |_, cx| cx.emit(SessionEvent::ChromeChanged));
        cx.run_until_parked();
        assert_eq!(told.get(), 1);
    }

    /// S1: a session its server put to sleep sleeps on while the Command
    /// center shows in place of its tab, also when its machine comes back.
    #[gpui_kit::test]
    fn the_command_center_wakes_no_session(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let asleep = |title: &str| SessionInfo {
            title: title.into(),
            hibernated: true,
            ..listed("off", Activity::Idle, None)
        };
        let (_dir, other_machine, _servers) = serve(Vec::new(), vec![asleep("off")], &mut cx);
        let machine = other_machine.fingerprint.clone();
        let key = SessionKey::Detached {
            machine: machine.clone(),
            session: "off".into(),
        };
        // The other machine's tab follows its session for real.
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_by_key(&key, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        let (app, server) = pair();
        cx.update(|_, cx| remote::reconnect(&machine, Some(app), &plain::hello(), cx));
        let list = [asleep("back")];
        server.send(&relay::sessions(&list)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let back = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let mut machines = remote::get(cx).unwrap().machines().iter();
                let found = machines.find(|m| m.saved.fingerprint == machine).unwrap();
                found.sessions.iter().any(|info| info.title == "back")
            })
        };
        while !back(&mut cx) {
            assert!(Instant::now() < deadline, "never listed");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        let incoming = server.incoming();
        let attached = |wait: Duration, cx: &mut VisualTestContext| {
            let deadline = Instant::now() + wait;
            loop {
                act(&workspace, cx, |_, _, _| ());
                while let Ok(message) = incoming.try_recv() {
                    if message["type"] == "attach" {
                        return true;
                    }
                }
                if Instant::now() > deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert!(!attached(Duration::from_millis(300), &mut cx), "woken");
        assert!(at_home(&workspace, &mut cx));
        // Its tab, shown, is what wakes it.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(usize::MAX, window, cx)
        });
        assert!(attached(Duration::from_secs(10), &mut cx));
    }
}
