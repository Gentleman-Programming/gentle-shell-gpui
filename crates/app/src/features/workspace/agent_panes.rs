//! An agent works the panes of the tab that shows its session
//! (`gentle-pane`, issue #874): splits its pane with a terminal or another
//! agent on the agent's own machine, beside or below that pane wherever it
//! is, without switching tabs or moving focus; lists the tab's panes;
//! reads a terminal of it, waits for text there, types a command or keys
//! into it; closes a pane. Its machine's server asks (`pane_request`, see
//! [`crate::features::remote::PaneRequest`]); the answer says what was
//! done, or why not. Panes are named by their [`PaneId`] (`p7`).

use gentle_core::agent_pane_reach;
use pi_rpc::remote::pane::{self, Direction, Key, PaneOp, PaneSplit};
use serde_json::{Value, json};

use super::*;
use crate::features::remote::{self, PaneAnswer};
use crate::features::terminal::TerminalView;
use crate::shared::themes;

/// Whether agents reach the panes of another machine than theirs in their
/// tab: Configuration › Remote access's switch, off unless saved on
/// ([`agent_pane_reach::SETTINGS_KEY`]).
pub(crate) struct OtherMachines(pub(crate) bool);

impl Global for OtherMachines {}

/// Whether agents reach other machines' panes; read from the settings file
/// the first time.
pub(crate) fn other_machines_allowed(cx: &mut App) -> bool {
    if let Some(allowed) = cx.try_global::<OtherMachines>() {
        return allowed.0;
    }
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, agent_pane_reach::SETTINGS_KEY))
        .is_some_and(|value| agent_pane_reach::from_json(&value));
    cx.set_global(OtherMachines(saved));
    saved
}

/// Turn it on or off and save it. Written at once (a click, a small file):
/// background writes could land out of order and keep an older choice.
pub(crate) fn allow_other_machines(allowed: bool, cx: &mut App) {
    cx.set_global(OtherMachines(allowed));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, agent_pane_reach::SETTINGS_KEY, Value::Bool(allowed))
    {
        eprintln!(
            "gentle-shell-gpui: could not save whether agents reach other machines' panes: {err}"
        );
    }
}

/// Why a built pane couldn't be placed beside the session's pane: its tab
/// isn't open as panes any more.
const NOT_OPEN: &str = "the pane showing this session isn't open";
/// Why a pane that started after its server stopped waiting was not shown.
const TOO_LATE: &str = "the pane took too long to open";
/// Why a terminal of this computer whose shell didn't start isn't shown.
const NO_SHELL: &str = "the terminal's shell didn't start";
/// Why an agent's `close` of its own pane is refused.
const OWN_PANE: &str = "an agent can't close its own pane";
/// The machine of a pane of this computer, as `list` names it.
const THIS_COMPUTER: &str = "this computer";
/// How often `wait` looks at the terminal again.
const WAIT_EVERY: Duration = Duration::from_millis(200);

/// The id an agent names pane `pane` by.
fn pane_name(pane: PaneId) -> String {
    format!("p{pane}")
}

/// What a terminal receives for `key`.
fn key_bytes(key: Key) -> Vec<u8> {
    match key {
        Key::Enter => b"\r".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Esc => b"\x1b".to_vec(),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Up => b"\x1b[A".to_vec(),
        Key::Down => b"\x1b[B".to_vec(),
        Key::Right => b"\x1b[C".to_vec(),
        Key::Left => b"\x1b[D".to_vec(),
        Key::Ctrl(letter) => vec![letter as u8 & 0x1f],
    }
}

impl Workspace {
    pub(super) fn on_pane_request(
        &mut self,
        action: &remote::PaneRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_op_for_agent(
            &action.machine,
            &action.session,
            &action.op,
            action.answer.clone(),
            window,
            cx,
        );
    }

    /// Do `op` on the panes of the tab holding the pane that shows the
    /// session `session` of the machine whose key is `machine`; `answer`
    /// gets what it did, or why not. With no pane of this workspace showing
    /// it, nothing is answered here: another window may show it, and the
    /// answer dropped by all says none does. Only the first workspace
    /// showing it does it ([`PaneAnswer::claim`]).
    pub(super) fn pane_op_for_agent(
        &mut self,
        machine: &str,
        session: &str,
        op: &PaneOp,
        answer: PaneAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(asking) = self.remote_session_pane(machine, session, cx) else {
            return;
        };
        if !answer.claim() {
            return;
        }
        // Read once from the settings file, for `tab_pane`.
        other_machines_allowed(cx);
        let done = match op {
            PaneOp::Split(split) => {
                return self.split_for_agent(machine, asking, split, answer, window, cx);
            }
            PaneOp::Wait {
                pane: id,
                text,
                timeout_secs,
            } => {
                return self.wait_for_agent(asking, machine, id, text, *timeout_secs, answer, cx);
            }
            PaneOp::List => self.list_for_agent(asking, cx),
            PaneOp::Read { pane: id, lines } => {
                // The protocol's bound, whatever a request says.
                let lines = (*lines).min(pane::MAX_READ_LINES) as usize;
                self.tab_terminal(asking, machine, id, cx)
                    .map(|terminal| json!({"text": terminal.read(cx).last_lines(lines)}))
            }
            PaneOp::Run { pane: id, command } => self
                .tab_terminal(asking, machine, id, cx)
                .and_then(|terminal| pane::typed_line(command, terminal.read(cx).typed_shell()))
                .and_then(|line| {
                    let line = format!("{line}\r").into_bytes();
                    self.type_for_agent(asking, machine, id, line, cx)
                }),
            PaneOp::Keys {
                pane: id,
                keys,
                text,
            } => {
                let bytes = match text {
                    Some(text) => text.clone().into_bytes(),
                    None => keys.iter().flat_map(|key| key_bytes(*key)).collect(),
                };
                self.type_for_agent(asking, machine, id, bytes, cx)
            }
            PaneOp::Close { pane: id } => {
                return self.close_for_agent(asking, machine, id, answer, window, cx);
            }
        };
        answer.send(done);
    }

    /// The terminal or agent pane named `id` (`p7`) in the tab holding
    /// `asking`, one `list` shows, that an agent of the machine whose key is
    /// `machine` reaches: one of its own machine, or of another while the
    /// person allows it ([`agent_pane_reach::reach`]).
    fn tab_pane(
        &self,
        asking: PaneId,
        machine: &str,
        id: &str,
        cx: &App,
    ) -> Result<PaneId, String> {
        let pane = self
            .pane_location(asking)
            .and_then(|(space, tab)| {
                let leaves = self.spaces[space].tabs[tab].leaves();
                leaves.into_iter().find(|pane| pane_name(*pane) == id)
            })
            .filter(|pane| {
                self.panes.get(pane).is_some_and(|pane| {
                    matches!(pane.item.kind, PaneKind::Terminal | PaneKind::Agent)
                })
            })
            .ok_or_else(|| format!("no pane {id} in this tab"))?;
        let (key, name) = self.pane_machine(&self.panes[&pane], cx);
        let allowed = cx.try_global::<OtherMachines>().is_some_and(|it| it.0);
        let switch = [
            language::text(cx, "settings.title"),
            language::text(cx, "settings.nav.remote_access"),
            language::text(cx, "settings.remote.agent_panes.switch"),
        ]
        .join(" → ");
        agent_pane_reach::reach(id, machine, &key, &name, allowed, &switch)?;
        Ok(pane)
    }

    /// The machine of `pane`: its key and its name as `list` shows it. A
    /// pane with no terminal or agent view yet is one of this computer:
    /// another machine's is built with its view.
    fn pane_machine(&self, pane: &Pane, cx: &App) -> (String, String) {
        let here = || {
            let this = gentle_core::remote_machines::THIS_MACHINE;
            (this.to_string(), THIS_COMPUTER.to_string())
        };
        if let Some(terminal) = pane.terminal_view() {
            return match terminal.read(cx).relay_terminal() {
                Some((machine, _)) => (
                    machine.to_string(),
                    remote::machine_name(machine, cx).unwrap_or_else(|| machine.to_string()),
                ),
                None => here(),
            };
        }
        match pane.session.as_ref().map(|session| session.read(cx)) {
            Some(session) => match session.remote_session() {
                Some(at) => (at.machine.clone(), at.machine_name.clone()),
                None => here(),
            },
            None => here(),
        }
    }

    /// The terminal of the pane named `id` in the tab holding `asking`, that
    /// an agent of the machine whose key is `machine` reaches.
    fn tab_terminal(
        &self,
        asking: PaneId,
        machine: &str,
        id: &str,
        cx: &App,
    ) -> Result<Entity<TerminalView>, String> {
        let pane = self.tab_pane(asking, machine, id, cx)?;
        self.panes
            .get(&pane)
            .and_then(Pane::terminal_view)
            .ok_or_else(|| format!("{id} is not a terminal"))
    }

    /// The terminal and agent panes of the tab holding `asking`, in its
    /// order: id, kind, machine, folder, and whether it is `asking`.
    fn list_for_agent(&self, asking: PaneId, cx: &App) -> Result<Value, String> {
        let (space, tab) = self
            .pane_location(asking)
            .ok_or_else(|| remote::NO_PANE.to_string())?;
        let panes: Vec<Value> = self.spaces[space].tabs[tab]
            .leaves()
            .into_iter()
            .filter_map(|id| {
                let pane = self.panes.get(&id)?;
                let (kind, cwd) = match pane.item.kind {
                    PaneKind::Terminal => {
                        let cwd = match pane.terminal_view().map(|view| view.read(cx)) {
                            Some(terminal) => match terminal.relay_terminal() {
                                Some((machine, shell)) => {
                                    remote::terminal_folder(machine, shell, cx)
                                        .map(|folder| folder.path().to_path_buf())
                                        .unwrap_or_default()
                                }
                                None => terminal.shell_cwd().unwrap_or_else(|| pane.cwd.clone()),
                            },
                            None => pane.cwd.clone(),
                        };
                        ("terminal", cwd)
                    }
                    PaneKind::Agent => {
                        let cwd = match pane.session.as_ref().map(|view| view.read(cx)) {
                            Some(session) => match session.remote_session() {
                                Some(at) => remote::session_cwd(at, cx).unwrap_or_default(),
                                None => session.cwd().clone(),
                            },
                            None => pane.cwd.clone(),
                        };
                        ("agent", cwd)
                    }
                    _ => return None,
                };
                let (_, machine) = self.pane_machine(pane, cx);
                Some((kind, machine, cwd, id))
            })
            .map(|(kind, machine, cwd, id)| {
                json!({
                    "id": pane_name(id),
                    "kind": kind,
                    "machine": machine,
                    "cwd": cwd.to_string_lossy(),
                    "self": id == asking,
                })
            })
            .collect();
        Ok(json!({"panes": panes}))
    }

    /// Type `bytes` into the terminal named `id` in the tab holding
    /// `asking`, now; why not, naming it, when it takes no input.
    fn type_for_agent(
        &self,
        asking: PaneId,
        machine: &str,
        id: &str,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let terminal = self.tab_terminal(asking, machine, id, cx)?;
        terminal
            .update(cx, |terminal, cx| terminal.try_input(bytes, cx))
            .map_err(|why| format!("{id}'s terminal {why}"))?;
        Ok(json!({}))
    }

    /// Answer `answer` once the terminal named `id` in the tab holding
    /// `asking` shows `text` (looked for every [`WAIT_EVERY`] in its last
    /// [`pane::MAX_READ_LINES`] lines), or why not: `timeout_secs` passed
    /// (the app's clock), or the pane isn't there or went away.
    #[allow(clippy::too_many_arguments)]
    fn wait_for_agent(
        &self,
        asking: PaneId,
        machine: &str,
        id: &str,
        text: &str,
        timeout_secs: u64,
        answer: PaneAnswer,
        cx: &mut Context<Self>,
    ) {
        if let Err(why) = self.tab_terminal(asking, machine, id, cx) {
            return answer.send(Err(why));
        }
        let (machine, id, text) = (machine.to_string(), id.to_string(), text.to_string());
        let timeout = Duration::from_secs(timeout_secs);
        cx.spawn(async move |this, cx| {
            let started = cx.background_executor().now();
            loop {
                let shown = this.update(cx, |this, cx| {
                    this.tab_terminal(asking, &machine, &id, cx)
                        .map(|terminal| {
                            let lines = pane::MAX_READ_LINES as usize;
                            terminal.read(cx).shows(&text, lines)
                        })
                });
                match shown {
                    Ok(Ok(true)) => return answer.send(Ok(json!({"found": true}))),
                    Ok(Ok(false)) => {}
                    Ok(Err(why)) => return answer.send(Err(why)),
                    Err(_) => return answer.send(Err(remote::NO_PANE.into())),
                }
                let waited = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(started);
                if waited >= timeout {
                    return answer.send(Err(format!(
                        "{text} didn't appear in {id} within {timeout_secs} seconds"
                    )));
                }
                cx.background_executor().timer(WAIT_EVERY).await;
            }
        })
        .detach();
    }

    /// Close the pane named `id` in the tab holding `asking` as its × does
    /// ([`Workspace::close_pane`]); never `asking` itself. `answer` hears
    /// once the pane is gone: now for one of this computer; for another
    /// machine's shell once that machine ended it (else why not, before its
    /// server stops waiting). When the × asks the person first (unsaved
    /// edits, an agent at work), the agent hears so right away: the person
    /// decides. A pane of this computer still there with no one asked
    /// didn't close.
    fn close_for_agent(
        &mut self,
        asking: PaneId,
        machine: &str,
        id: &str,
        answer: PaneAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = match self.tab_pane(asking, machine, id, cx) {
            Ok(pane) => pane,
            Err(why) => return answer.send(Err(why)),
        };
        if pane == asking {
            return answer.send(Err(OWN_PANE.into()));
        }
        let relay = self
            .panes
            .get(&pane)
            .and_then(Pane::terminal_view)
            .is_some_and(|terminal| terminal.read(cx).is_remote());
        self.close_pane(pane, window, cx);
        if !self.panes.contains_key(&pane) {
            return answer.send(Ok(json!({})));
        }
        if window.has_active_dialog(cx) {
            return answer.send(Err(format!("the person was asked to confirm closing {id}")));
        }
        if !relay {
            return answer.send(Err(format!("{id} didn't close")));
        }
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WAIT_EVERY).await;
                match this.update(cx, |this, _| this.panes.contains_key(&pane)) {
                    Ok(false) => return answer.send(Ok(json!({}))),
                    Ok(true) => {}
                    Err(_) => return answer.send(Err(remote::NO_PANE.into())),
                }
                if answer.late(cx.background_executor().now()) {
                    return answer.send(Err(format!("{id}'s terminal didn't end")));
                }
            }
        })
        .detach();
    }

    /// Split pane `target`, which shows a session of the machine whose key
    /// is `machine`, as `split` asks, with a terminal or an agent on that
    /// machine; `answer` gets the new pane's id and where it opened, or why
    /// not.
    fn split_for_agent(
        &mut self,
        machine: &str,
        target: PaneId,
        split: &PaneSplit,
        answer: PaneAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = split.cwd.clone() else {
            answer.send(Err(remote::NO_FOLDER.into()));
            return;
        };
        let here = machine == gentle_core::remote_machines::THIS_MACHINE;
        match (split.kind, here) {
            (pane::PaneKind::Terminal, true) => {
                // Only this computer's agents are served: its panes are
                // this computer's, wherever new tabs run.
                let Some(new) = self.new_local_terminal_pane(cwd, window, cx) else {
                    answer.send(Err("Gentle Shell Desktop can't open a terminal here".into()));
                    return;
                };
                // Its pane would take nothing: not shown.
                let started = self.panes.get(&new).and_then(Pane::terminal_view);
                if started.is_some_and(|terminal| !terminal.read(cx).has_pty()) {
                    self.panes.remove(&new);
                    answer.send(Err(NO_SHELL.into()));
                    return;
                }
                let placed = self.place_for_agent(target, new, split.direction, window, cx);
                answer
                    .send(placed.and_then(|ok| self.run_in(new, &split.command, cx).map(|()| ok)));
            }
            (pane::PaneKind::Agent, true) => {
                let new = self.new_agent_pane(cwd, None, None, false, window, cx);
                if let Some(session) = self.panes.get(&new).and_then(|p| p.session.clone()) {
                    session.update(cx, |session, _| {
                        session.set_fork_backend(gentle_core::backend::Backend::Local)
                    });
                }
                let placed = self.place_for_agent(target, new, split.direction, window, cx);
                // Started wherever it went, a tab not shown included; the
                // focus stays.
                if placed.is_ok()
                    && let Some(session) = self.panes.get(&new).and_then(|p| p.session.clone())
                {
                    session.update(cx, |session, cx| session.ensure_started(window, cx));
                }
                answer.send(placed);
            }
            (pane::PaneKind::Terminal, false) => {
                let cwd = cwd.to_string_lossy().into_owned();
                self.relay_terminal_for_agent(machine, target, cwd, split, answer, window, cx);
            }
            (pane::PaneKind::Agent, false) => {
                let cwd = cwd.to_string_lossy().into_owned();
                self.remote_agent_for_agent(machine, target, &cwd, split, answer, window, cx);
            }
        }
    }

    /// A terminal on the machine whose key is `machine`, in `cwd` there,
    /// running `command`, placed beside `target` once that machine opened
    /// it. One that can't be shown (its pane closed meanwhile, the window
    /// is gone, or it opened after its server stopped waiting) is ended
    /// there before the answer ([`end_unshown_terminal`]). It opens leased
    /// where that machine leases terminals, and is kept only once placed:
    /// one whose answer is lost with its connection is ended there.
    #[allow(clippy::too_many_arguments)]
    fn relay_terminal_for_agent(
        &mut self,
        machine: &str,
        target: PaneId,
        cwd: String,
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
        let command = split.command.clone();
        cx.spawn_in(window, async move |this, cx| {
            let connection =
                match remote::start_leased_terminal(there, start, unavailable, cx).await {
                    Ok(connection) => connection,
                    Err(why) => return answer.send(Err(format!("{why:#}"))),
                };
            let terminal = connection.id().to_string();
            let late = answer.late(cx.background_executor().now()) || answer.cancelled();
            // Taken by the pane that shows it; else still here to end it.
            let mut connection = Some(connection);
            // Whether its command was typed there, once it shows.
            let mut ran = Ok(());
            let placed = this
                .update_in(cx, |this, window, cx| {
                    remote::refresh_terminals(&machine, cx);
                    if late {
                        return Err(TOO_LATE.to_string());
                    }
                    if this.pane_location(target).is_none() {
                        return Err(remote::NO_PANE.to_string());
                    }
                    let Some(connection) = connection.take() else {
                        return Err(remote::NO_PANE.to_string());
                    };
                    let keeper = connection.keeper();
                    let new = this.relay_terminal_item(
                        machine.clone(),
                        title,
                        connection,
                        None,
                        window,
                        cx,
                    );
                    let placed = this.place_for_agent(target, new, direction, window, cx);
                    if placed.is_ok() {
                        // Shown: no longer ended with its connection there.
                        if let Some(Err(why)) = keeper.map(remote::Keeper::keep) {
                            eprintln!(
                                "gentle-shell-gpui: could not keep the terminal of {}: {why:#}",
                                pane_name(new)
                            );
                        }
                        ran = this.run_in(new, &command, cx);
                    }
                    placed
                })
                .unwrap_or_else(|_| Err(remote::NO_PANE.into()));
            if placed.is_err() {
                let app: &gpui_kit::AsyncApp = cx;
                app.update(|cx| end_unshown_terminal(&machine, &terminal, connection, cx));
            }
            answer.send(placed.and_then(|ok| ran.map(|()| ok)));
        })
        .detach();
    }

    /// A new agent session on the machine whose key is `machine`, in `cwd`
    /// there, placed beside `target` once that machine started it. One that
    /// can't be shown (its pane closed meanwhile, the machine isn't listed,
    /// the window is gone, or it started after its server stopped waiting)
    /// is closed there before the answer.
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
            let session = match started {
                Ok(session) => session,
                Err(why) => return answer.send(Err(why)),
            };
            let late = answer.late(cx.background_executor().now()) || answer.cancelled();
            let placed = this
                .update_in(cx, |this, window, cx| {
                    if late {
                        return Err(TOO_LATE.to_string());
                    }
                    let (Some((space, _)), Some(at)) = (
                        this.pane_location(target),
                        remote::session_ref(&machine, &session, cx),
                    ) else {
                        return Err(remote::NO_PANE.to_string());
                    };
                    // Its tab's workspace folder, as a remote tab's.
                    let root = this.spaces[space].root.clone();
                    let view = cx.new(|cx| SessionView::new_remote(root.clone(), at, window, cx));
                    let new = this.agent_pane(view, root, None, window, cx);
                    this.place_for_agent(target, new, direction, window, cx)
                })
                .unwrap_or_else(|_| Err(remote::NO_PANE.into()));
            // No pane follows it: no agent left running there unseen.
            if placed.is_err() {
                let app: &gpui_kit::AsyncApp = cx;
                app.update(|cx| {
                    if let Err(why) = remote::close_session(&machine, &session, None, cx) {
                        eprintln!(
                            "gentle-shell-gpui: could not close the agent no pane shows ({session}): {why}"
                        );
                    }
                });
            }
            answer.send(placed);
        })
        .detach();
    }

    /// Type `command` (none: nothing) and Enter in terminal pane `pane`,
    /// which is open, once its shell is ready; or why not, naming it.
    fn run_in(
        &self,
        pane: PaneId,
        command: &[String],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let terminal = self.panes.get(&pane).and_then(Pane::terminal_view);
        let Some(terminal) = terminal.filter(|_| !command.is_empty()) else {
            return Ok(());
        };
        let line = pane::typed_line(command, terminal.read(cx).typed_shell())
            .map_err(|why| format!("{} opened, but {why}", pane_name(pane)))?;
        terminal
            .update(cx, |terminal, cx| terminal.run_when_ready(&line, cx))
            .map_err(|why| format!("{} opened, but its terminal {why}", pane_name(pane)))
    }

    /// Put built pane `new` beside `target`, in whichever tab holds it, as
    /// an agent asked (`direction`, else where it fits); with no room for
    /// both, a tab of its own in the same workspace. The shown tab and the
    /// focus stay as they are. Its id and where it went (`split`'s answer),
    /// or why not: `target` is gone or its tab can't take it, and `new`
    /// goes too (the caller ends what it runs elsewhere).
    fn place_for_agent(
        &mut self,
        target: PaneId,
        new: PaneId,
        direction: Option<Direction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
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
        let placed = if fits {
            self.spaces[space].tabs[tab]
                .built_tree_mut()
                .is_some_and(|tree| tree.insert(&target, new, axis, false))
                .then(|| direction_of(axis))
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
            Some(Direction::Tab)
        };
        let Some(placed) = placed else {
            self.panes.remove(&new);
            return Err(NOT_OPEN.into());
        };
        self.schedule_save(cx);
        cx.notify();
        Ok(json!({"pane": pane_name(new), "direction": placed}))
    }
}

/// End shell `terminal` of the machine whose key is `machine`, which no pane
/// shows: on its own connection `live` while it still has it, so its
/// `terminal_close` goes out before that connection closes; else (its pane
/// took it and went, or it's gone) on a fresh one. A failure is logged: the
/// shell may be left running there.
fn end_unshown_terminal(
    machine: &str,
    terminal: &str,
    live: Option<remote::RelayTerminal>,
    cx: &mut App,
) {
    if let Some(live) = live {
        match live.end_and_finish() {
            Ok(()) => return,
            Err(why) => eprintln!(
                "gentle-shell-gpui: could not end the terminal no pane shows ({terminal}) on its connection: {why:#}"
            ),
        }
    }
    match remote::close_detached_terminal(machine, terminal, cx) {
        Ok(closing) => {
            let terminal = terminal.to_string();
            cx.spawn(async move |_cx| {
                if let Err(why) = closing.await {
                    eprintln!(
                        "gentle-shell-gpui: could not close the terminal no pane shows ({terminal}): {why:#}"
                    );
                }
            })
            .detach();
        }
        Err(why) => eprintln!(
            "gentle-shell-gpui: could not close the terminal no pane shows ({terminal}): {why:#}"
        ),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::pane::{Direction, Key, PaneKind as Kind, PaneOp, PaneSplit};
    use pi_rpc::remote::relay::{self as wire, SessionInfo};
    use pi_rpc::remote::{Connection, Stream};
    use serde_json::{Value, json};

    use super::super::render::tests::drawn_workspace;
    use super::super::{Invisible, PaneItem, PaneKind, PaneTree, Space, SplitAxis, Workspace};
    use crate::features::remote::{self, PaneAnswer, SavedMachine, SessionRef};
    use crate::features::session::{InertTestBackend, SessionView};
    #[cfg(unix)]
    use crate::features::terminal::TerminalView;
    #[cfg(unix)]
    use crate::shared::pane::{PaneFactories, PaneFactory};
    #[cfg(unix)]
    use gentle_core::backend::Backend;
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
            // Dropped, a connection cuts what it hasn't written yet.
            list.finish();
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

    /// A tab following `studio`'s session `session`, shown and focused;
    /// its pane.
    fn studio_tab(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        session: &str,
    ) -> super::PaneId {
        let at = SessionRef {
            machine: studio().fingerprint,
            machine_name: "studio".into(),
            session: session.into(),
            title: "app".into(),
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                ws.focused_pane().unwrap()
            })
        })
    }

    fn split(kind: Kind, direction: Option<Direction>, cwd: &str, command: &[&str]) -> PaneOp {
        PaneOp::Split(PaneSplit {
            kind,
            direction,
            cwd: Some(cwd.into()),
            command: command.iter().map(|word| word.to_string()).collect(),
        })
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
        let agent = studio_tab(&workspace, &mut cx, "s1");
        // Another tab shown and focused (one whose focus is drawn, as a
        // real pane's is: the request reaches the workspace from there).
        let other = studio_tab(&workspace, &mut cx, "s2");
        let (shown, focused) =
            workspace.read_with(&cx, |ws, _| (ws.space().unwrap().active, ws.focused_pane()));
        assert_eq!(focused, Some(other));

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
        let answered = up_to_answer(&mut cx, &server).pop();
        workspace.read_with(&cx, |ws, cx| {
            let (new, _) = ws
                .relay_terminal_pane(&studio().fingerprint, "t1", cx)
                .unwrap();
            assert_eq!(
                answered,
                Some(json!({"type":"pane_result", "id":"p1",
                    "ok":{"pane":format!("p{new}"), "direction":"down"}}))
            );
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

    /// A machine whose server leases terminals (`terminalLease`) opens an
    /// agent's terminal leased to its connection, and is told to keep it
    /// only once its pane is placed; one whose request was cancelled
    /// meanwhile is never kept, but ended. A server that doesn't say so
    /// hears neither.
    #[gpui_kit::test]
    fn a_remote_terminal_is_leased_until_its_pane_is_placed(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-terminal-lease");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true,
            "terminalLease":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");
        let asked = split(Kind::Terminal, Some(Direction::Right), "/home/me/app", &[]);

        let shell = queue_terminal(&mut cx, &hello);
        server
            .send(&wire::pane_request("p1", "s1", &asked))
            .unwrap();
        assert_eq!(
            next_of(&mut cx, &shell, "terminal_open"),
            json!({"type":"terminal_open", "id":"open", "cwd":"/home/me/app",
                "rows":24, "cols":80, "lease":true})
        );
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        let kept = next_of(&mut cx, &shell, "terminal_keep");
        assert_eq!(
            (&kept["terminal"], kept["id"].is_string()),
            (&json!("t1"), true)
        );
        // Sent once the pane was placed (in the same update): it is shown.
        workspace.read_with(&cx, |ws, cx| {
            assert!(
                ws.relay_terminal_pane(&studio().fingerprint, "t1", cx)
                    .is_some()
            );
        });
        assert_eq!(
            up_to_answer(&mut cx, &server).last().unwrap()["ok"]["direction"],
            "right"
        );

        let shell = queue_terminal(&mut cx, &hello);
        server
            .send(&wire::pane_request("p2", "s1", &asked))
            .unwrap();
        assert_eq!(next_of(&mut cx, &shell, "terminal_open")["lease"], true);
        server.send(&wire::pane_cancel("p2")).unwrap();
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t2"}))
            .unwrap();
        let mut sent = up_to(&mut cx, &shell, "terminal_close");
        cx.run_until_parked();
        sent.extend(std::iter::from_fn(|| shell.incoming().try_recv().ok()));
        assert!(
            sent.iter().all(|record| record["type"] != "terminal_keep"),
            "kept a terminal no pane shows: {sent:?}"
        );

        // An older server: no lease, no keep.
        let older = json!({"type":"hello", "version":1, "terminalSessions":true});
        let shell = queue_terminal(&mut cx, &older);
        server
            .send(&wire::pane_request("p3", "s1", &asked))
            .unwrap();
        assert!(
            next_of(&mut cx, &shell, "terminal_open")
                .get("lease")
                .is_none()
        );
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t3"}))
            .unwrap();
        assert_eq!(up_to_answer(&mut cx, &server).last().unwrap()["id"], "p3");
        cx.run_until_parked();
        let sent: Vec<Value> = std::iter::from_fn(|| shell.incoming().try_recv().ok()).collect();
        assert!(
            sent.iter().all(|record| record["type"] != "terminal_keep"),
            "an older server was told terminal_keep: {sent:?}"
        );
    }

    /// Another machine's agent asks for a terminal and its pane closes
    /// before that machine opened it: the shell is ended there on its own
    /// connection, the agent hears no pane shows its session, and no pane
    /// shows the shell.
    #[gpui_kit::test]
    fn a_remote_terminal_whose_pane_closed_meanwhile_is_ended_there(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-terminal-unshown");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        let agent = studio_tab(&workspace, &mut cx, "s1");
        studio_tab(&workspace, &mut cx, "s2");

        let shell = queue_terminal(&mut cx, &hello);
        let asked = split(Kind::Terminal, None, "/home/me/app", &["cargo", "test"]);
        server
            .send(&wire::pane_request("p1", "s1", &asked))
            .unwrap();
        next_of(&mut cx, &shell, "terminal_open");
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_pane_now(agent, window, cx)));
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        assert_eq!(
            up_to_answer(&mut cx, &server).last(),
            Some(&json!({"type":"pane_result", "id":"p1", "error":remote::NO_PANE}))
        );
        let ended = next_of(&mut cx, &shell, "terminal_close");
        assert_eq!(ended["terminal"], "t1");
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, cx| {
            assert!(
                ws.relay_terminal_pane(&studio().fingerprint, "t1", cx)
                    .is_none()
            );
        });
    }

    /// Another machine's server stops waiting for the terminal its agent
    /// asked for (`pane_cancel`) before that machine opened it: the shell
    /// is ended there, no pane shows it, and the server hears nothing more.
    #[gpui_kit::test]
    fn a_remote_terminal_whose_request_was_cancelled_is_ended_there(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-terminal-cancelled");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");

        let shell = queue_terminal(&mut cx, &hello);
        let asked = split(Kind::Terminal, None, "/home/me/app", &["cargo", "test"]);
        server
            .send(&wire::pane_request("p1", "s1", &asked))
            .unwrap();
        next_of(&mut cx, &shell, "terminal_open");
        server.send(&wire::pane_cancel("p1")).unwrap();
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        let ended = next_of(&mut cx, &shell, "terminal_close");
        assert_eq!(ended["terminal"], "t1");
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, cx| {
            assert!(
                ws.relay_terminal_pane(&studio().fingerprint, "t1", cx)
                    .is_none()
            );
        });
    }

    /// Another machine's connection is lost before the terminal its agent
    /// asked for opened: its server can't hear the answer, so the shell is
    /// ended there and no pane shows it.
    #[gpui_kit::test]
    fn a_remote_terminal_whose_machine_was_lost_meanwhile_is_ended_there(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-terminal-lost");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");

        let shell = queue_terminal(&mut cx, &hello);
        let asked = split(Kind::Terminal, None, "/home/me/app", &["cargo", "test"]);
        server
            .send(&wire::pane_request("p1", "s1", &asked))
            .unwrap();
        next_of(&mut cx, &shell, "terminal_open");
        cx.update(|_, cx| remote::reconnect(&studio().fingerprint, None, &hello, cx));
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        let ended = next_of(&mut cx, &shell, "terminal_close");
        assert_eq!(ended["terminal"], "t1");
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, cx| {
            assert!(
                ws.relay_terminal_pane(&studio().fingerprint, "t1", cx)
                    .is_none()
            );
        });
    }

    /// A request no pane shows, one that can't be read, one without a
    /// folder, and a terminal on a machine whose server opens none: each
    /// is answered once, why, and nothing opens.
    #[gpui_kit::test]
    fn a_request_nothing_here_can_split_is_answered_why_once(cx: &mut TestAppContext) {
        let dir = Scratch::new("refused");
        let hello = json!({"type":"hello", "version":1});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");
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
        for (id, session, mut op, why) in cases {
            op["op"] = json!("split");
            server
                .send(&json!({"type":"pane_request", "id":id, "session":session, "op":op}))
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

    /// A drawn workspace whose agents start nothing, showing a tab with
    /// this machine's session `s1`; that pane, the app's end of its server's
    /// connection and the server's.
    fn with_served_agent(
        cx: &mut TestAppContext,
        dir: &Scratch,
    ) -> (
        Entity<Workspace>,
        VisualTestContext,
        super::PaneId,
        Arc<Connection>,
        Connection,
    ) {
        cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
        let (desktop, server) = relay_pair();
        let agent = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let view = cx.new(|cx| {
                    SessionView::new_served(dir.0.clone(), "s1".into(), None, window, cx)
                });
                let agent = ws.agent_pane(view, dir.0.clone(), None, window, cx);
                ws.push_pane_tab(agent, window, cx);
                agent
            })
        });
        (workspace, cx, agent, Arc::new(desktop), server)
    }

    /// Ask, as this machine's agent of session `s1` (its server's end of
    /// the app's connection `desktop`, `server`), for `op` as request `id`;
    /// the app's answer.
    fn ask_here(
        workspace: &Entity<Workspace>,
        desktop: &Arc<Connection>,
        server: &Connection,
        id: &str,
        op: PaneOp,
        cx: &mut VisualTestContext,
    ) -> Value {
        let waits = wire::pane_wait(&op);
        let answer = PaneAnswer::new(desktop.clone(), id, cx.executor().now(), waits);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.pane_op_for_agent(THIS_MACHINE, "s1", &op, answer, window, cx)
            })
        });
        let answered = next_of(cx, server, "pane_result");
        assert_eq!(answered["id"], id);
        answered
    }

    /// This machine's agent gets a terminal and another agent here, in the
    /// folder asked: beside it where it has room when no side is asked,
    /// below when asked; with no room below, a tab of its own that isn't
    /// shown, and the agent hears so. The shown tab and the focus stay on
    /// the agent.
    #[gpui_kit::test]
    fn this_machines_agent_gets_panes_here_beside_below_or_in_a_tab_of_their_own(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("here");
        let (workspace, mut cx, agent, desktop, server) = with_served_agent(cx, &dir);
        let folder = dir.0.join("sub");
        let ask = |id: &str, asked: PaneOp, cx: &mut VisualTestContext| {
            let answered = ask_here(&workspace, &desktop, &server, id, asked, cx);
            answered["ok"]["direction"].clone()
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
            "tab"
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

    /// Every workspace showing the session hears the request (one per
    /// window): the first splits its pane, the others leave theirs, and the
    /// agent hears once.
    #[gpui_kit::test]
    fn only_the_first_workspace_showing_the_session_splits_it(cx: &mut TestAppContext) {
        let dir = Scratch::new("claimed");
        let (workspace, mut cx, _agent, desktop, server) = with_served_agent(cx, &dir);
        let panes = workspace.read_with(&cx, |ws, _| ws.panes.len());
        // Kept to the end: a dropped connection cuts what it hasn't written.
        let asked = split(Kind::Agent, None, dir.0.to_str().unwrap(), &[]);
        let answer = PaneAnswer::new(
            desktop.clone(),
            "p1",
            cx.executor().now(),
            wire::pane_wait(&asked),
        );
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                for _ in 0..2 {
                    ws.pane_op_for_agent(THIS_MACHINE, "s1", &asked, answer.clone(), window, cx);
                }
            })
        });
        assert_eq!(next_of(&mut cx, &server, "pane_result")["id"], "p1");
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.panes.len(), panes + 1));
    }

    /// This machine's agent gets another agent here: it starts once,
    /// whether it opens beside it in the shown tab or in a tab of its own
    /// that isn't shown.
    #[gpui_kit::test]
    fn this_machines_new_agent_starts_once_in_the_shown_tab_or_one_of_its_own(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("starts");
        let (workspace, mut cx, _agent, desktop, server) = with_served_agent(cx, &dir);
        let cwd = dir.0.to_str().unwrap();
        let starts = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| cx.global::<InertTestBackend>().0.get())
        };
        let ask = |id: &str, asked: PaneOp, cx: &mut VisualTestContext| {
            let answered = ask_here(&workspace, &desktop, &server, id, asked, cx);
            answered["ok"]["direction"].clone()
        };
        let before = starts(&mut cx);
        assert_eq!(
            ask(
                "p1",
                split(Kind::Agent, Some(Direction::Right), cwd, &[]),
                &mut cx
            ),
            "right"
        );
        assert_eq!(starts(&mut cx), before + 1, "beside it in the shown tab");
        assert_eq!(
            ask(
                "p2",
                split(Kind::Terminal, Some(Direction::Down), cwd, &[]),
                &mut cx
            ),
            "down"
        );
        assert_eq!(
            ask(
                "p3",
                split(Kind::Agent, Some(Direction::Down), cwd, &[]),
                &mut cx
            ),
            "tab"
        );
        assert_eq!(starts(&mut cx), before + 2, "in a tab of its own");
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.space().unwrap().active, 0));
    }

    /// This machine's agent asks for a terminal whose shell can't start:
    /// no pane is placed, and the agent hears why. Unix only, as a shell of
    /// the test's choosing is.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_terminal_whose_shell_did_not_start_is_not_placed(cx: &mut TestAppContext) {
        let dir = Scratch::new("no-shell");
        let (workspace, mut cx, _agent, desktop, server) = with_served_agent(cx, &dir);
        let panes = workspace.read_with(&cx, |ws, _| ws.panes.len());
        let factory: PaneFactory = Rc::new(
            |cwd: PathBuf, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
                let missing = || ("/nonexistent/gentle-shell".to_string(), Vec::new());
                let view = cx.new(|cx| TerminalView::with_shell(cwd, missing, window, cx));
                PaneItem {
                    kind: PaneKind::Terminal,
                    focus: cx.focus_handle(),
                    view: view.into(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                }
            },
        );
        cx.update(|_, cx| {
            cx.set_global(PaneFactories {
                local_terminal: Some(factory),
                ..Default::default()
            })
        });
        let asked = split(Kind::Terminal, None, dir.0.to_str().unwrap(), &[]);
        let answered = ask_here(&workspace, &desktop, &server, "p1", asked, &mut cx);
        assert_eq!(answered["error"], super::NO_SHELL, "{answered}");
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.panes.len(), panes));
    }

    /// This machine's agent's panes are this computer's whatever new tabs
    /// run on: its terminal is a shell here and its agent starts here. Unix
    /// only, as the isolated child process it saves the backend in.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn this_machines_agent_gets_panes_of_this_computer_whatever_new_tabs_run_on(
        cx: &mut TestAppContext,
    ) {
        // Its own process: the choice is saved in the app's settings.
        if crate::features::workspace::isolated_with_shell(
            "features::workspace::agent_panes::tests::this_machines_agent_gets_panes_of_this_computer_whatever_new_tabs_run_on",
            false,
        ) {
            return;
        }
        crate::features::backend::save(&Backend::Command {
            prefix: vec!["false".into()],
        })
        .unwrap();
        let dir = Scratch::new("local");
        let (workspace, mut cx, _agent, desktop, server) = with_served_agent(cx, &dir);
        let built: Rc<RefCell<Vec<&str>>> = Rc::default();
        let factory = |which: &'static str| -> PaneFactory {
            let built = built.clone();
            Rc::new(
                move |_: PathBuf, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
                    built.borrow_mut().push(which);
                    PaneItem {
                        kind: PaneKind::Terminal,
                        view: cx.new(|_| Invisible).into(),
                        focus: cx.focus_handle(),
                        title: Rc::new(|_| "Terminal".into()),
                        unsaved: None,
                    }
                },
            )
        };
        cx.update(|_, cx| {
            cx.set_global(PaneFactories {
                terminal: Some(factory("saved")),
                local_terminal: Some(factory("local")),
                ..Default::default()
            })
        });
        let cwd = dir.0.to_str().unwrap();
        let asked = split(Kind::Terminal, Some(Direction::Right), cwd, &[]);
        ask_here(&workspace, &desktop, &server, "p1", asked, &mut cx);
        let asked = split(Kind::Agent, Some(Direction::Down), cwd, &[]);
        let answered = ask_here(&workspace, &desktop, &server, "p2", asked, &mut cx);
        assert_eq!(*built.borrow(), ["local"]);
        let new: super::PaneId = answered["ok"]["pane"].as_str().unwrap()[1..]
            .parse()
            .unwrap();
        workspace.read_with(&cx, |ws, cx| {
            let agent = ws.panes[&new].session.as_ref().unwrap().read(cx);
            assert_eq!(agent.credential_backend(), Backend::Local);
        });
    }

    /// Ask `studio`'s server end `server` for an agent beside the pane
    /// showing its session `session`, as request `id`; the `open` the app
    /// sends there for it.
    fn ask_agent(
        cx: &mut VisualTestContext,
        server: &Connection,
        id: &str,
        session: &str,
    ) -> Value {
        let asked = split(Kind::Agent, Some(Direction::Right), "/home/me/app", &[]);
        server
            .send(&wire::pane_request(id, session, &asked))
            .unwrap();
        next_of(cx, server, "open")
    }

    /// What the app sends `peer` up to its next `pane_result`, that one
    /// last. The app's clock stays put: waiting here never makes a pane
    /// late ([`PaneAnswer::late`]).
    fn up_to_answer(cx: &mut VisualTestContext, peer: &Connection) -> Vec<Value> {
        up_to(cx, peer, "pane_result")
    }

    /// What the app sent to `peer` up to its first message of `kind`.
    fn up_to(cx: &mut VisualTestContext, peer: &Connection, kind: &str) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let incoming = peer.incoming();
        let mut sent = Vec::new();
        loop {
            cx.run_until_parked();
            while let Ok(record) = incoming.try_recv() {
                let last = record["type"] == kind;
                sent.push(record);
                if last {
                    return sent;
                }
            }
            assert!(Instant::now() < deadline, "the app sent no {kind}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Another machine's agent asks for another agent beside it: a session
    /// starts on that machine in the folder asked, and a pane following it
    /// opens beside the agent's. One that starts once the asking pane
    /// closed, or after its server stopped waiting, is closed on that
    /// machine before the agent hears why, and no pane follows it.
    #[gpui_kit::test]
    fn a_remote_agent_gets_an_agent_there_and_one_it_cant_show_is_closed_there(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("remote-agent");
        let hello = json!({"type":"hello", "version":1});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        let fingerprint = studio().fingerprint;
        let agent = studio_tab(&workspace, &mut cx, "s1");

        let open = ask_agent(&mut cx, &server, "p1", "s1");
        assert_eq!(open["cwd"], "/home/me/app");
        server
            .send(&json!({"type":"opened", "id":open["id"].clone(), "session":"s2"}))
            .unwrap();
        let answered = up_to_answer(&mut cx, &server).pop();
        let beside = workspace.read_with(&cx, |ws, cx| {
            let beside = ws.remote_session_pane(&fingerprint, "s2", cx).unwrap();
            assert_eq!(
                answered,
                Some(json!({"type":"pane_result", "id":"p1",
                    "ok":{"pane":format!("p{beside}"), "direction":"right"}}))
            );
            let (space, tab) = ws.pane_location(agent).unwrap();
            assert_eq!(
                ws.spaces[space].tabs[tab].built_tree(),
                Some(&PaneTree::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Leaf(agent)),
                    second: Box::new(PaneTree::Leaf(beside)),
                })
            );
            beside
        });

        // The asking pane closes while the session starts.
        let open = ask_agent(&mut cx, &server, "p2", "s2");
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.close_pane_now(beside, window, cx))
        });
        server
            .send(&json!({"type":"opened", "id":open["id"].clone(), "session":"s3"}))
            .unwrap();
        let sent = up_to_answer(&mut cx, &server);
        assert!(sent.contains(&wire::close("s3")), "{sent:?}");
        assert_eq!(
            sent.last(),
            Some(&json!({"type":"pane_result", "id":"p2", "error":remote::NO_PANE}))
        );

        // The session starts after the server stopped waiting.
        let open = ask_agent(&mut cx, &server, "p3", "s1");
        cx.executor()
            .advance_clock(Duration::from_millis(wire::PANE_TIMEOUT_MS));
        server
            .send(&json!({"type":"opened", "id":open["id"].clone(), "session":"s4"}))
            .unwrap();
        let sent = up_to_answer(&mut cx, &server);
        assert!(sent.contains(&wire::close("s4")), "{sent:?}");
        assert_eq!(
            sent.last(),
            Some(&json!({"type":"pane_result", "id":"p3", "error":super::TOO_LATE}))
        );

        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, cx| {
            for session in ["s3", "s4"] {
                assert_eq!(ws.remote_session_pane(&fingerprint, session, cx), None);
            }
            let (space, tab) = ws.pane_location(agent).unwrap();
            assert_eq!(
                ws.spaces[space].tabs[tab].built_tree(),
                Some(&PaneTree::Leaf(agent))
            );
        });
    }

    /// Each key `gentle-pane keys` names is the bytes a terminal reads for
    /// it.
    #[test]
    fn keys_are_the_bytes_a_terminal_reads() {
        let cases: Vec<(Key, &[u8])> = vec![
            (Key::Enter, &b"\r"[..]),
            (Key::Tab, &b"\t"[..]),
            (Key::Esc, &b"\x1b"[..]),
            (Key::Backspace, &b"\x7f"[..]),
            (Key::Up, &b"\x1b[A"[..]),
            (Key::Down, &b"\x1b[B"[..]),
            (Key::Right, &b"\x1b[C"[..]),
            (Key::Left, &b"\x1b[D"[..]),
            (Key::Ctrl('a'), &b"\x01"[..]),
            (Key::Ctrl('c'), &b"\x03"[..]),
            (Key::Ctrl('d'), &b"\x04"[..]),
            (Key::Ctrl('z'), &b"\x1a"[..]),
        ];
        for (key, bytes) in cases {
            assert_eq!(super::key_bytes(key), bytes, "{key:?}");
        }
    }

    /// Ask `studio`'s server end `server`, as its agent of session `s1`, for
    /// `op` as request `id`; the app's answer.
    fn ask_there(server: &Connection, id: &str, op: PaneOp, cx: &mut VisualTestContext) -> Value {
        server.send(&wire::pane_request(id, "s1", &op)).unwrap();
        let answered = next_of(cx, server, "pane_result");
        assert_eq!(answered["id"], id);
        answered
    }

    /// A terminal `studio` opens (its relay end `shell`, as `t1`) beside
    /// the pane of its session `s1`, as that agent asked; its pane's id.
    fn terminal_beside(
        cx: &mut VisualTestContext,
        server: &Connection,
        shell: &Connection,
    ) -> String {
        let asked = split(Kind::Terminal, Some(Direction::Right), "/home/me/app", &[]);
        server
            .send(&wire::pane_request("r1", "s1", &asked))
            .unwrap();
        next_of(cx, shell, "terminal_open");
        shell
            .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"t1"}))
            .unwrap();
        let opened = up_to_answer(cx, server).pop().unwrap();
        assert_eq!(opened["ok"]["direction"], "right", "{opened}");
        opened["ok"]["pane"].as_str().unwrap().to_string()
    }

    /// A terminal whose shell ended, while its pane is still there (the
    /// workspace closes it on `Exited`), takes no command or keys, and the
    /// agent hears so rather than that they were typed.
    #[gpui_kit::test]
    fn a_terminal_whose_shell_ended_takes_no_command_or_keys(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-exited");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");
        let shell = queue_terminal(&mut cx, &hello);
        let terminal = terminal_beside(&mut cx, &server, &shell);
        let pane: super::PaneId = terminal[1..].parse().unwrap();
        // Nothing closes its pane when it ends: the moment before that.
        let view = cx.update(|_, cx| {
            workspace.update(cx, |ws, _| {
                let pane = ws.panes.get_mut(&pane).unwrap();
                pane._subscriptions.clear();
                pane.terminal_view().unwrap()
            })
        });
        shell
            .send(&json!({"type":"terminal_exit", "terminal":"t1"}))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !view.read_with(&cx, |view, _| view.has_exited()) {
            assert!(Instant::now() < deadline, "the shell never ended");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        let typed = [
            PaneOp::Run {
                pane: terminal.clone(),
                command: vec!["ls".into()],
            },
            PaneOp::Keys {
                pane: terminal.clone(),
                keys: vec![Key::Enter],
                text: None,
            },
        ];
        for op in typed {
            assert_eq!(
                ask_there(&server, "r2", op, &mut cx)["error"],
                format!("{terminal}'s terminal has exited")
            );
        }
    }

    /// A terminal whose connection to its machine ended stays, readable,
    /// but takes no input until it reattaches: `run` and `keys` answer so,
    /// naming it, rather than that they were typed.
    #[gpui_kit::test]
    fn a_terminal_whose_connection_ended_takes_no_command_or_keys(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-detached");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");
        let shell = queue_terminal(&mut cx, &hello);
        let terminal = terminal_beside(&mut cx, &server, &shell);
        drop(shell);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !workspace.read_with(&cx, |ws, cx| {
            ws.relay_terminal_pane(&studio().fingerprint, "t1", cx)
                .is_some_and(|(_, view)| view.can_reattach())
        }) {
            assert!(Instant::now() < deadline, "the connection never ended");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        let typed = [
            PaneOp::Run {
                pane: terminal.clone(),
                command: vec!["ls".into()],
            },
            PaneOp::Keys {
                pane: terminal.clone(),
                keys: vec![Key::Enter],
                text: None,
            },
        ];
        for op in typed {
            assert_eq!(
                ask_there(&server, "r2", op, &mut cx)["error"],
                format!("{terminal}'s terminal isn't connected")
            );
        }
        let read = PaneOp::Read {
            pane: terminal,
            lines: 5,
        };
        assert!(ask_there(&server, "r3", read, &mut cx)["ok"].is_object());
    }

    /// This machine's agent closes a pane of its tab as its × does: one
    /// with nothing to lose goes, and the agent hears so once it's gone;
    /// for an agent at work the person is asked, the pane stays, and the
    /// agent hears the person was asked. A pane `list` leaves out (neither
    /// a terminal nor an agent) is no pane of its tab.
    #[gpui_kit::test]
    fn this_machines_agent_closes_a_pane_or_hears_the_person_was_asked(cx: &mut TestAppContext) {
        let dir = Scratch::new("close-here");
        let (workspace, mut cx, agent, desktop, server) = with_served_agent(cx, &dir);
        let cwd = dir.0.to_str().unwrap();
        let ask = |id: &str, op: PaneOp, cx: &mut VisualTestContext| {
            ask_here(&workspace, &desktop, &server, id, op, cx)
        };
        let opened = |answered: Value| answered["ok"]["pane"].as_str().unwrap().to_string();
        let terminal = opened(ask(
            "r1",
            split(Kind::Terminal, Some(Direction::Right), cwd, &[]),
            &mut cx,
        ));
        let below = opened(ask(
            "r2",
            split(Kind::Agent, Some(Direction::Down), cwd, &[]),
            &mut cx,
        ));
        let canvas = cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let item = PaneItem {
                    kind: PaneKind::Canvas,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Canvas".into()),
                    unsaved: None,
                };
                let canvas = ws.register_built_pane(item, dir.0.clone(), None, cx);
                let (space, tab) = ws.pane_location(agent).unwrap();
                let tree = ws.spaces[space].tabs[tab].built_tree_mut().unwrap();
                assert!(tree.insert(&agent, canvas, SplitAxis::Horizontal, false));
                format!("p{canvas}")
            })
        });

        let listed = ask("r3", PaneOp::List, &mut cx)["ok"]["panes"].clone();
        assert!(
            listed.as_array().unwrap().iter().all(|p| p["id"] != canvas),
            "{listed}"
        );
        let close = |pane: &str| PaneOp::Close { pane: pane.into() };
        assert_eq!(
            ask("r4", close(&canvas), &mut cx)["error"],
            format!("no pane {canvas} in this tab")
        );

        assert_eq!(ask("r5", close(&terminal), &mut cx)["ok"], json!({}));
        let gone: super::PaneId = terminal[1..].parse().unwrap();
        workspace.read_with(&cx, |ws, _| assert!(!ws.panes.contains_key(&gone)));

        // Its agent at work: the × asks the person first.
        let busy: super::PaneId = below[1..].parse().unwrap();
        let op = close(&below);
        let answer = PaneAnswer::new(
            desktop.clone(),
            "r6",
            cx.executor().now(),
            wire::pane_wait(&op),
        );
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.panes.get_mut(&busy).unwrap().running = true;
                ws.pane_op_for_agent(THIS_MACHINE, "s1", &op, answer, window, cx)
            })
        });
        assert_eq!(
            next_of(&mut cx, &server, "pane_result"),
            json!({"type":"pane_result", "id":"r6",
                "error":format!("the person was asked to confirm closing {below}")})
        );
        cx.update(|window, cx| assert!(window.has_active_dialog(cx)));
        workspace.read_with(&cx, |ws, _| assert!(ws.panes.contains_key(&busy)));
    }

    /// Another machine's agent works the terminal it opened beside it: its
    /// tab's panes are listed (ids, kinds, machine, which one is itself);
    /// the terminal's text is waited for and read; a command and keys typed
    /// there reach that machine's shell; waiting for text that never comes
    /// ends after its timeout; a pane of another tab, an unknown one, one
    /// that isn't a terminal and its own (to close) are refused why; and
    /// closing the terminal ends it there and takes its pane away.
    #[gpui_kit::test]
    fn a_remote_agent_lists_reads_waits_on_types_into_and_closes_the_terminal_beside_it(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("remote-ops");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        let agent = studio_tab(&workspace, &mut cx, "s1");
        let other = studio_tab(&workspace, &mut cx, "s2");
        let (agent_id, other_id) = (format!("p{agent}"), format!("p{other}"));

        let shell = queue_terminal(&mut cx, &hello);
        let terminal = terminal_beside(&mut cx, &server, &shell);
        let pane: super::PaneId = terminal[1..].parse().unwrap();

        let ask = |id: &str, op: PaneOp, cx: &mut VisualTestContext| ask_there(&server, id, op, cx);
        assert_eq!(
            ask("r2", PaneOp::List, &mut cx)["ok"],
            json!({"panes":[
                {"id":agent_id, "kind":"agent", "machine":"studio", "cwd":"", "self":true},
                {"id":terminal, "kind":"terminal", "machine":"studio", "cwd":"", "self":false},
            ]})
        );

        shell
            .send(&json!({"type":"terminal_output", "terminal":"t1",
                "data": STANDARD.encode(b"building\r\nready> ")}))
            .unwrap();
        let wait = |text: &str, timeout_secs| PaneOp::Wait {
            pane: terminal.clone(),
            text: text.into(),
            timeout_secs,
        };
        assert_eq!(
            ask("r3", wait("ready>", 5), &mut cx)["ok"],
            json!({"found":true})
        );
        let read = |lines| PaneOp::Read {
            pane: terminal.clone(),
            lines,
        };
        assert_eq!(
            ask("r4", read(1), &mut cx)["ok"],
            json!({"text":"ready>\n"})
        );
        assert_eq!(
            ask("r5", read(50), &mut cx)["ok"],
            json!({"text":"building\nready>\n"})
        );
        assert_eq!(
            ask("r6", wait("never", 1), &mut cx)["error"],
            format!("never didn't appear in {terminal} within 1 seconds")
        );

        let typed = [
            (
                PaneOp::Run {
                    pane: terminal.clone(),
                    command: vec!["ls".into(), "-la".into()],
                },
                &b"ls -la\r"[..],
            ),
            (
                PaneOp::Keys {
                    pane: terminal.clone(),
                    keys: vec![Key::Ctrl('c'), Key::Up, Key::Enter],
                    text: None,
                },
                &b"\x03\x1b[A\r"[..],
            ),
            (
                PaneOp::Keys {
                    pane: terminal.clone(),
                    keys: vec![],
                    text: Some("y".into()),
                },
                &b"y"[..],
            ),
        ];
        for (op, bytes) in typed {
            assert_eq!(ask("r7", op, &mut cx)["ok"], json!({}));
            let input = next_of(&mut cx, &shell, "terminal_input");
            assert_eq!(input["terminal"], "t1");
            assert_eq!(input["data"], STANDARD.encode(bytes));
        }

        let refused = [
            (
                PaneOp::Read {
                    pane: "p999".into(),
                    lines: 5,
                },
                "no pane p999 in this tab".to_string(),
            ),
            (
                PaneOp::Read {
                    pane: other_id.clone(),
                    lines: 5,
                },
                format!("no pane {other_id} in this tab"),
            ),
            (
                PaneOp::Run {
                    pane: agent_id.clone(),
                    command: vec!["ls".into()],
                },
                format!("{agent_id} is not a terminal"),
            ),
            (
                PaneOp::Close {
                    pane: agent_id.clone(),
                },
                super::OWN_PANE.to_string(),
            ),
        ];
        for (op, why) in refused {
            assert_eq!(ask("r8", op, &mut cx)["error"], why);
        }

        // Answered once the shell ended there and its pane went, not before.
        let close = PaneOp::Close {
            pane: terminal.clone(),
        };
        server
            .send(&wire::pane_request("r9", "s1", &close))
            .unwrap();
        let closing = next_of(&mut cx, &shell, "terminal_close");
        assert_eq!(closing["terminal"], "t1");
        let early = server.incoming();
        while let Ok(record) = early.try_recv() {
            assert_ne!(record["type"], "pane_result", "answered before it closed");
        }
        workspace.read_with(&cx, |ws, _| assert!(ws.panes.contains_key(&pane)));
        shell
            .send(&json!({"type":"terminal_closed", "terminal":"t1", "id":closing["id"]}))
            .unwrap();
        assert_eq!(
            next_of(&mut cx, &server, "pane_result"),
            json!({"type":"pane_result", "id":"r9", "ok":{}})
        );
        workspace.read_with(&cx, |ws, _| {
            assert!(
                !ws.panes.contains_key(&pane),
                "the closed terminal's pane stayed"
            );
            let (space, tab) = ws.pane_location(agent).unwrap();
            assert_eq!(
                ws.spaces[space].tabs[tab].built_tree(),
                Some(&PaneTree::Leaf(agent))
            );
        });
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
    }

    /// This machine's agent lists the panes of its tab in their order:
    /// itself, marked, then the agent and the terminal it opened, each on
    /// this computer in its folder.
    #[gpui_kit::test]
    fn this_machines_agent_lists_the_panes_of_its_tab(cx: &mut TestAppContext) {
        let dir = Scratch::new("list-here");
        let (workspace, mut cx, agent, desktop, server) = with_served_agent(cx, &dir);
        let folder = dir.0.join("sub");
        std::fs::create_dir_all(&folder).unwrap();
        let cwd = folder.to_str().unwrap();
        let ask = |id: &str, op: PaneOp, cx: &mut VisualTestContext| {
            ask_here(&workspace, &desktop, &server, id, op, cx)
        };
        let terminal = ask(
            "r1",
            split(Kind::Terminal, Some(Direction::Right), cwd, &[]),
            &mut cx,
        );
        let below = ask(
            "r2",
            split(Kind::Agent, Some(Direction::Down), cwd, &[]),
            &mut cx,
        );
        let listed = ask("r3", PaneOp::List, &mut cx)["ok"]["panes"].clone();
        // The shell's folder as its process tells it once it wrote, else
        // the pane's (a test's terminal runs no shell).
        let shell_folder = listed[2]["cwd"].clone();
        let canonical = folder.canonicalize().unwrap();
        assert!(
            shell_folder == cwd || shell_folder == canonical.to_str().unwrap(),
            "{shell_folder}"
        );
        assert_eq!(
            listed,
            json!([
                {"id":format!("p{agent}"), "kind":"agent", "machine":"this computer",
                    "cwd":dir.0.to_str().unwrap(), "self":true},
                {"id":below["ok"]["pane"], "kind":"agent", "machine":"this computer",
                    "cwd":cwd, "self":false},
                {"id":terminal["ok"]["pane"], "kind":"terminal", "machine":"this computer",
                    "cwd":shell_folder, "self":false},
            ])
        );
    }

    /// A terminal and an agent pane of the tab with no view yet are
    /// listed too: their kind, this computer and their pane's folder.
    #[gpui_kit::test]
    fn panes_with_no_view_yet_are_listed_on_this_computer_in_their_folder(cx: &mut TestAppContext) {
        let dir = Scratch::new("list-viewless");
        let (workspace, mut cx, agent, desktop, server) = with_served_agent(cx, &dir);
        let (terminal_dir, agent_dir) = (dir.0.join("t"), dir.0.join("a"));
        let added = cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                [
                    (PaneKind::Terminal, terminal_dir.clone()),
                    (PaneKind::Agent, agent_dir.clone()),
                ]
                .map(|(kind, cwd)| {
                    let item = PaneItem {
                        kind,
                        view: cx.new(|_| Invisible).into(),
                        focus: cx.focus_handle(),
                        title: Rc::new(|_| "Stand-in".into()),
                        unsaved: None,
                    };
                    let pane = ws.register_built_pane(item, cwd, None, cx);
                    assert!(ws.panes[&pane].terminal_view().is_none());
                    assert!(ws.panes[&pane].session.is_none());
                    let (space, tab) = ws.pane_location(agent).unwrap();
                    let tree = ws.spaces[space].tabs[tab].built_tree_mut().unwrap();
                    assert!(tree.insert(&agent, pane, SplitAxis::Horizontal, false));
                    format!("p{pane}")
                })
            })
        });
        let listed = ask_here(&workspace, &desktop, &server, "r1", PaneOp::List, &mut cx);
        let panes = listed["ok"]["panes"].as_array().unwrap().clone();
        let entry = |id: &str| panes.iter().find(|pane| pane["id"] == id).cloned();
        assert_eq!(
            entry(&added[0]),
            Some(
                json!({"id":added[0], "kind":"terminal", "machine":"this computer",
                "cwd":terminal_dir.to_str().unwrap(), "self":false})
            )
        );
        assert_eq!(
            entry(&added[1]),
            Some(
                json!({"id":added[1], "kind":"agent", "machine":"this computer",
                "cwd":agent_dir.to_str().unwrap(), "self":false})
            )
        );
    }

    /// `read` asking for more lines than [`pane::MAX_READ_LINES`] gets that
    /// many at most: the last ones.
    #[gpui_kit::test]
    fn read_gives_at_most_the_protocols_lines(cx: &mut TestAppContext) {
        let dir = Scratch::new("read-most");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");
        let shell = queue_terminal(&mut cx, &hello);
        let terminal = terminal_beside(&mut cx, &server, &shell);

        let most = super::pane::MAX_READ_LINES as usize;
        let written = most + 500;
        let output: Vec<u8> = (1..=written)
            .flat_map(|n| format!("{n}\r\n").into_bytes())
            .collect();
        // Each message within what a terminal's output may carry.
        for chunk in output.chunks(4096) {
            shell
                .send(&json!({"type":"terminal_output", "terminal":"t1",
                    "data": STANDARD.encode(chunk)}))
                .unwrap();
        }
        let last = written.to_string();
        let wait = PaneOp::Wait {
            pane: terminal.clone(),
            text: last.clone(),
            timeout_secs: 5,
        };
        assert_eq!(
            ask_there(&server, "r2", wait, &mut cx)["ok"],
            json!({"found":true})
        );
        let read = PaneOp::Read {
            pane: terminal.clone(),
            lines: super::pane::MAX_READ_LINES * 3,
        };
        let text = ask_there(&server, "r3", read, &mut cx)["ok"]["text"]
            .as_str()
            .unwrap()
            .to_string();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), most);
        assert_eq!(lines.last(), Some(&last.as_str()));
        assert_eq!(
            lines.first(),
            Some(&(written - most + 1).to_string().as_str())
        );
    }

    /// Another machine's agent closes the terminal beside it and that
    /// machine never ends it: the agent hears the terminal didn't end
    /// before its server stops waiting, and the pane stays.
    #[gpui_kit::test]
    fn closing_a_remote_terminal_its_machine_never_ends_says_so_in_time(cx: &mut TestAppContext) {
        let dir = Scratch::new("remote-close-late");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        studio_tab(&workspace, &mut cx, "s1");
        let shell = queue_terminal(&mut cx, &hello);
        let terminal = terminal_beside(&mut cx, &server, &shell);
        let pane: super::PaneId = terminal[1..].parse().unwrap();

        let close = PaneOp::Close {
            pane: terminal.clone(),
        };
        let asked = cx.executor().now();
        server
            .send(&wire::pane_request("r2", "s1", &close))
            .unwrap();
        assert_eq!(next_of(&mut cx, &shell, "terminal_close")["terminal"], "t1");
        // No `terminal_closed`: the app's clock runs until it answers.
        assert_eq!(
            next_of(&mut cx, &server, "pane_result"),
            json!({"type":"pane_result", "id":"r2",
                "error":format!("{terminal}'s terminal didn't end")})
        );
        let answered = cx.executor().now().saturating_duration_since(asked);
        assert!(
            answered < wire::pane_wait(&close),
            "answered after its server stopped waiting: {answered:?}"
        );
        workspace.read_with(&cx, |ws, _| assert!(ws.panes.contains_key(&pane)));
        assert_eq!(answers_after(&mut cx, &server), Vec::<Value>::new());
    }

    /// What the app sent `peer` from now on that types into or ends a
    /// shell, while its clock runs a while.
    #[cfg(unix)]
    fn shell_effects_after(cx: &mut VisualTestContext, peer: &Connection) -> Vec<Value> {
        let incoming = peer.incoming();
        let mut sent = Vec::new();
        for _ in 0..20 {
            cx.run_until_parked();
            while let Ok(record) = incoming.try_recv() {
                if record["type"] == "terminal_input" || record["type"] == "terminal_close" {
                    sent.push(record);
                }
            }
            cx.executor().advance_clock(Duration::from_millis(100));
            std::thread::sleep(Duration::from_millis(5));
        }
        sent
    }

    /// One tab holds `studio`'s agent and the terminal it opened there,
    /// and this machine's agent and a terminal the person opened here. Each
    /// agent reads, types into and closes the panes of its own machine,
    /// the person's included; another machine's are refused, naming the
    /// switch that allows them, the pane stays and nothing reaches its
    /// shell, until the person turns the switch on. Unix only, as a shell
    /// of the test's choosing is.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn an_agent_reaches_its_own_machines_panes_and_another_machines_only_once_allowed(
        cx: &mut TestAppContext,
    ) {
        let dir = Scratch::new("reach");
        let hello = json!({"type":"hello", "version":1, "terminalSessions":true});
        let (workspace, mut cx, server) = with_studio(cx, &dir, &hello);
        let remote_agent = studio_tab(&workspace, &mut cx, "s1");
        let shell = queue_terminal(&mut cx, &hello);
        let there = terminal_beside(&mut cx, &server, &shell);
        let there_pane: super::PaneId = there[1..].parse().unwrap();

        // This machine's agent and a terminal the person opened, in the
        // same tab.
        let (desktop, local) = relay_pair();
        let desktop = Arc::new(desktop);
        let factory: PaneFactory = Rc::new(
            |cwd: PathBuf, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
                let shell = || ("/bin/sh".to_string(), Vec::new());
                let view = cx.new(|cx| TerminalView::with_shell(cwd, shell, window, cx));
                PaneItem {
                    kind: PaneKind::Terminal,
                    focus: cx.focus_handle(),
                    view: view.into(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                }
            },
        );
        let here = cx.update(|window, cx| {
            cx.set_global(super::OtherMachines(false));
            cx.set_global(PaneFactories {
                local_terminal: Some(factory),
                ..Default::default()
            });
            workspace.update(cx, |ws, cx| {
                let view = cx.new(|cx| {
                    SessionView::new_served(dir.0.clone(), "s1".into(), None, window, cx)
                });
                let agent = ws.agent_pane(view, dir.0.clone(), None, window, cx);
                let terminal = ws
                    .new_local_terminal_pane(dir.0.clone(), window, cx)
                    .unwrap();
                let (space, tab) = ws.pane_location(remote_agent).unwrap();
                let tree = ws.spaces[space].tabs[tab].built_tree_mut().unwrap();
                assert!(tree.insert(&remote_agent, agent, SplitAxis::Vertical, false));
                assert!(tree.insert(&agent, terminal, SplitAxis::Vertical, false));
                format!("p{terminal}")
            })
        });
        let here_pane: super::PaneId = here[1..].parse().unwrap();
        let ask_local = |id: &str, op: PaneOp, cx: &mut VisualTestContext| {
            ask_here(&workspace, &desktop, &local, id, op, cx)
        };
        let ask_remote =
            |id: &str, op: PaneOp, cx: &mut VisualTestContext| ask_there(&server, id, op, cx);
        let switch = "Configuration → Remote access → Agents reach other machines' panes";
        let refused = |id: &str, machine: &str| {
            json!(format!(
                "{id} is on another machine ({machine}): turn on {switch} to let agents reach it"
            ))
        };
        let ops = |pane: &str| {
            [
                PaneOp::Read {
                    pane: pane.into(),
                    lines: 5,
                },
                PaneOp::Wait {
                    pane: pane.into(),
                    text: "ready".into(),
                    timeout_secs: 1,
                },
                PaneOp::Run {
                    pane: pane.into(),
                    command: vec!["ls".into()],
                },
                PaneOp::Keys {
                    pane: pane.into(),
                    keys: vec![Key::Ctrl('c')],
                    text: None,
                },
                PaneOp::Close { pane: pane.into() },
            ]
        };

        // Another machine's panes: refused, untouched.
        for op in ops(&there) {
            assert_eq!(
                ask_local("r1", op, &mut cx)["error"],
                refused(&there, "studio")
            );
        }
        for op in ops(&here) {
            assert_eq!(
                ask_remote("r2", op, &mut cx)["error"],
                refused(&here, "this computer")
            );
        }
        assert_eq!(shell_effects_after(&mut cx, &shell), Vec::<Value>::new());
        workspace.read_with(&cx, |ws, _| {
            assert!(ws.panes.contains_key(&there_pane));
            assert!(ws.panes.contains_key(&here_pane));
        });
        // `list` still shows them, with their machine.
        let listed = ask_local("r3", PaneOp::List, &mut cx)["ok"]["panes"].clone();
        let machine = |id: &str| {
            listed
                .as_array()
                .unwrap()
                .iter()
                .find(|pane| pane["id"] == id)
                .map(|pane| pane["machine"].clone())
        };
        assert_eq!(machine(&there), Some(json!("studio")), "{listed}");
        assert_eq!(machine(&here), Some(json!("this computer")), "{listed}");

        // Its own machine's, the person's terminal included: reached.
        let read = |pane: &str| PaneOp::Read {
            pane: pane.into(),
            lines: 5,
        };
        let answered = ask_local("r4", read(&here), &mut cx);
        assert!(answered["ok"].is_object(), "{answered}");
        let run = PaneOp::Run {
            pane: here.clone(),
            command: vec!["true".into()],
        };
        assert_eq!(ask_local("r4", run, &mut cx)["ok"], json!({}));
        let keys = |pane: &str| PaneOp::Keys {
            pane: pane.into(),
            keys: vec![],
            text: Some("y".into()),
        };
        assert_eq!(ask_remote("r5", keys(&there), &mut cx)["ok"], json!({}));
        assert_eq!(
            next_of(&mut cx, &shell, "terminal_input")["data"],
            STANDARD.encode(b"y")
        );

        // Allowed: another machine's too.
        cx.update(|_, cx| super::allow_other_machines(true, cx));
        assert_eq!(ask_local("r6", keys(&there), &mut cx)["ok"], json!({}));
        assert_eq!(
            next_of(&mut cx, &shell, "terminal_input")["data"],
            STANDARD.encode(b"y")
        );
        assert!(ask_remote("r7", read(&here), &mut cx)["ok"].is_object());
        // And this machine's agent closes the person's terminal here.
        let close = PaneOp::Close { pane: here.clone() };
        assert_eq!(ask_local("r8", close, &mut cx)["ok"], json!({}));
        workspace.read_with(&cx, |ws, _| assert!(!ws.panes.contains_key(&here_pane)));
    }
}
