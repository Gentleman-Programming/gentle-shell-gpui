//! What the title bar's meter asks the window (`features/resource_meter`):
//! which conversations and terminals run on this computer and in which
//! process, and going to one of them.

use gentle_core::remote_machines::THIS_MACHINE;
use gentle_core::resource_meter::Known;
use pi_rpc::remote::relay::SessionInfo;

use super::*;
use crate::features::remote::{self, MachineState};
use crate::features::resource_meter::{Place, PlaceKey, Places};
use crate::features::terminal::TerminalView;

/// The sessions of this computer's server, while it is there to say them.
fn served(cx: &App) -> &[SessionInfo] {
    remote::this_computer(cx)
        .filter(|machine| machine.state == MachineState::Connected)
        .map_or(&[], |machine| &machine.sessions)
}

/// How the processes of a terminal of this computer are told, while its shell
/// runs.
fn terminal_known(terminal: &TerminalView) -> Option<Known> {
    Some(Known {
        pid: Some(terminal.shell_pid()?),
        mark: Some(terminal.mark().to_owned()),
    })
}

impl Workspace {
    /// Every conversation and terminal of this computer, never those of
    /// another machine. An agent asleep has no process, but something it
    /// left running may be there.
    pub(crate) fn measured_places(&self, cx: &App) -> Places {
        let served = served(cx);
        let (sessions, spaces) = self.all_sessions(cx);
        let mut known: Vec<Place> = sessions
            .into_iter()
            .filter(|session| session.machine.is_none())
            .filter_map(|session| {
                let known = self.session_known(&session.key, served, cx)?;
                let working = match session.running_subagents {
                    0 => None,
                    1 => Some(language::text(cx, "meter.helpers.one")),
                    n => {
                        let many = language::text(cx, "meter.helpers.many");
                        Some(many.replace("{}", &n.to_string()))
                    }
                };
                Some(Place {
                    key: PlaceKey::Session(session.key),
                    known,
                    title: session.title,
                    about: [Some(session.workspace.name), working]
                        .into_iter()
                        .flatten()
                        .collect(),
                })
            })
            .collect();
        let mut panes: Vec<_> = self.panes.iter().collect();
        panes.sort_by_key(|(id, _)| **id);
        known.extend(panes.into_iter().filter_map(|(id, pane)| {
            let terminal = pane.item.view.clone().downcast::<TerminalView>().ok()?;
            let (space, _) = self.pane_location(*id)?;
            Some(Place {
                key: PlaceKey::Terminal(*id),
                known: terminal_known(terminal.read(cx))?,
                title: language::text(cx, "meter.terminal"),
                about: vec![spaces[space].name.clone(), pane.title.to_string()],
            })
        }));
        known.extend(self.floating_terminal.as_ref().and_then(|float| {
            let terminal = float.view.read(cx);
            Some(Place {
                key: PlaceKey::FloatingTerminal,
                known: terminal_known(terminal)?,
                title: language::text(cx, "meter.floating_terminal"),
                about: vec![terminal.title().to_string()],
            })
        }));
        let mut awake = served
            .iter()
            .filter(|info| !info.hibernated && info.error.is_none())
            .peekable();
        Places {
            known,
            unnamed: awake.peek().is_some() && awake.all(|info| info.pid.is_none()),
        }
    }

    /// How the processes of session `key` are told: its agent, its tab's own
    /// or the one this computer's server says, and its conversation's file.
    fn session_known(&self, key: &SessionKey, served: &[SessionInfo], cx: &App) -> Option<Known> {
        let listed = |id: &str| served.iter().find(|info| info.id == id);
        let (pid, info, file) = match key {
            SessionKey::Pane(id) => {
                let agent = self.pane_agent(*id, cx)?;
                let agent = agent.read(cx);
                // This computer's by another of its addresses too.
                let followed = agent.remote_session().map(|at| at.session.as_str());
                (
                    agent.process().map(|process| process.pid()),
                    agent.served().or(followed).and_then(listed),
                    agent.session_file(),
                )
            }
            SessionKey::Saved { tab, leaf } => {
                let mut tabs = self.spaces.iter().flat_map(|space| &space.tabs);
                let TabState::Unbuilt(saved) = &tabs.find(|found| found.id == *tab)?.state else {
                    return None;
                };
                let leaves = saved.layout.leaves();
                let pane = leaves.get(*leaf)?;
                let info = pane.served.as_deref().and_then(listed);
                (None, info, pane.session.clone())
            }
            SessionKey::Detached { machine, session } => {
                let here = machine == THIS_MACHINE;
                (None, here.then(|| listed(session)).flatten(), None)
            }
        };
        // The server's words first: they are the agent's own, which it gives
        // to what it runs.
        let said = info.and_then(|info| info.session_file.clone());
        let known = Known {
            pid: pid.or_else(|| info?.pid),
            mark: said.or_else(|| file?.into_os_string().into_string().ok()),
        };
        (known != Known::default()).then_some(known)
    }

    /// Show what `key` names, over which nothing stays: it may be asked from
    /// the meter's own window. Nothing happens when it is gone, nor while a
    /// question waits here for its answer.
    pub(crate) fn show_measured(
        &mut self,
        key: &PlaceKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        if matches!(key, PlaceKey::FloatingTerminal) {
            if self.floating_terminal.is_some() && !self.floating_terminal_visible() {
                self.on_toggle_floating_terminal(&ToggleFloatingTerminal, window, cx);
            }
            return;
        }
        match &self.overlay {
            // As on Esc, which asks about what isn't saved.
            Some((Overlay::Profiles(_), _)) => {
                window.dispatch_action(Box::new(CloseOverlay), cx);
            }
            _ => self.dismiss_overlay(window, cx),
        }
        self.dismiss_floating_terminal(cx);
        if let Some(browser) = self.maximized_browser(cx) {
            browser.update(cx, |browser, cx| browser.restore(cx));
        }
        match key {
            PlaceKey::Terminal(pane) => self.reveal_pane(*pane, window, cx),
            PlaceKey::Session(key) => self.open_by_key(key, window, cx),
            PlaceKey::FloatingTerminal => {}
        }
    }
}
