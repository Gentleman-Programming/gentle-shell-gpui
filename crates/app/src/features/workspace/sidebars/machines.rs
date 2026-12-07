//! Machines, under the workspaces: each other machine this computer
//! reaches, how its connection stands, and its sessions on an indent guide.
//! A session opens as a tab of the shown workspace, or shows the tab
//! already following it; a server's `+` asks for a folder to start one in.
//! With no other machine the section isn't drawn.
//!
//! This machine's sessions list under Workspaces instead, each once: as
//! the tab that holds it, or, held by none (left running in background;
//! a closed tab's runs on hidden), detached under the workspace
//! whose folder holds its own (`remote_machines::place_sessions`), where
//! opening it gives a tab attached to it and its × stops it.

use super::parts::{INDENT, ROW};
use super::*;
use crate::features::remote::{self, MachineState, SavedMachine, SessionRef};
use gentle_core::remote_machines::{self as machines, Placement, SessionStatus, Tone};

/// Whether folders compare without case: the file system doesn't tell
/// `Repo` from `repo` apart.
const IGNORE_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// One of this machine's sessions no tab holds, as the sidebar lists it.
pub(super) struct Detached {
    pub at: SessionRef,
    pub status: Option<SessionStatus>,
    /// Where its agent runs, as its server says.
    pub cwd: Option<String>,
    /// Under which workspace it lists; never [`Placement::Tab`].
    pub placement: Placement,
}

/// A machine as the sidebar lists it: saved, its connection, how many
/// sessions it has, and the ones a search leaves with their status.
type Listed = (
    SavedMachine,
    MachineState,
    usize,
    Vec<(String, String, Option<SessionStatus>)>,
);

impl Workspace {
    /// The Machines section, while another machine is saved; while
    /// searching, only the machines and sessions that match.
    pub(super) fn machines_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = remote::get(cx)?;
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let found = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
        let machines: Vec<Listed> = state
            .machines()
            .iter()
            .filter(|machine| machines::in_machines(&machine.saved))
            .filter_map(|machine| {
                let named = found(&machine.saved.name);
                let sessions: Vec<_> = machine
                    .sessions
                    .iter()
                    .filter(|info| named || found(&info.title))
                    .map(|info| (info.id.clone(), info.title.clone(), machine.status(info)))
                    .collect();
                (named || !sessions.is_empty()).then(|| {
                    let total = machine.sessions.len();
                    (
                        machine.saved.clone(),
                        machine.state.clone(),
                        total,
                        sessions,
                    )
                })
            })
            .collect();
        if machines.is_empty() {
            return None;
        }
        let mut section = v_flex().gap_px().child(
            h_flex()
                .px_2()
                .pt_3()
                .pb_1()
                .justify_between()
                .child(ui::section_label(language::text(
                    cx,
                    "workspace.machines.section",
                )))
                .child(self.machine_action(
                    "sidebar-add-machine",
                    language::text(cx, "workspace.machines.add"),
                    None,
                    cx,
                )),
        );
        for (ix, (saved, connection, total, sessions)) in machines.into_iter().enumerate() {
            section = section.child(self.machine_sidebar_row(ix, &saved, &connection, total, cx));
            let mut guide = v_flex()
                .flex_none()
                .ml(rems(10. / 16.))
                .pl(rems(4. / 16.))
                .border_l_1()
                .border_color(ui::border().opacity(0.6))
                .gap_px();
            if sessions.is_empty() && connection == MachineState::Connected {
                guide = guide.child(Self::quiet_row(
                    language::text(cx, "workspace.sidebar.no_sessions"),
                    INDENT - 14.,
                ));
            }
            for (n, (id, title, status)) in sessions.into_iter().enumerate() {
                let at = SessionRef {
                    machine: saved.fingerprint.clone(),
                    machine_name: saved.name.clone(),
                    session: id,
                    title,
                };
                guide =
                    guide.child(self.remote_session_row(format!("{ix}-{n}"), at, status, None, cx));
            }
            section = section.child(guide);
        }
        Some(section)
    }

    /// This machine's sessions no tab holds, each with where it lists, in
    /// its server's order.
    pub(super) fn detached_sessions(&self, cx: &App) -> Vec<Detached> {
        let Some(here) = remote::get(cx).and_then(|state| {
            state
                .machines()
                .iter()
                .find(|machine| machine.saved.is_this_machine())
        }) else {
            return Vec::new();
        };
        let open = self.served_here(cx);
        let open: Vec<&str> = open.iter().map(String::as_str).collect();
        let roots = self.space_roots();
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let listed: Vec<(&str, Option<&str>)> = here
            .sessions
            .iter()
            .map(|info| (info.id.as_str(), info.cwd.as_deref()))
            .collect();
        machines::place_sessions(&listed, &open, &roots, IGNORE_CASE)
            .into_iter()
            .zip(&here.sessions)
            .filter(|(placement, _)| *placement != Placement::Tab)
            .map(|(placement, info)| Detached {
                at: SessionRef {
                    machine: here.saved.fingerprint.clone(),
                    machine_name: here.saved.name.clone(),
                    session: info.id.clone(),
                    title: info.title.clone(),
                },
                status: here.status(info),
                cwd: info.cwd.clone(),
                placement,
            })
            .collect()
    }

    /// Where a session of this machine running in `cwd` lists once no tab
    /// holds it: the workspace whose folder holds `cwd`, if one does.
    pub(in super::super) fn workspace_holding(&self, cwd: Option<&str>) -> Option<usize> {
        let roots = self.space_roots();
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        match machines::place_sessions(&[("", cwd)], &[], &roots, IGNORE_CASE)[..] {
            [Placement::Workspace(index)] => Some(index),
            _ => None,
        }
    }

    fn space_roots(&self) -> Vec<String> {
        self.spaces
            .iter()
            .map(|space| space.root.to_string_lossy().into_owned())
            .collect()
    }

    /// The ids of this machine's sessions a tab holds: the agents of built
    /// tabs (a canvas's floating one too), and the sessions tabs not built
    /// yet follow once shown.
    fn served_here(&self, cx: &App) -> Vec<String> {
        let built = self.panes.iter().filter_map(|(id, pane)| {
            let agent = pane
                .session
                .clone()
                .or_else(|| self.canvas_view(*id)?.read(cx).agent_session())?;
            agent.read(cx).served().map(str::to_string)
        });
        let unbuilt = self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .filter_map(|tab| tab.state.unbuilt())
            .flat_map(|saved| saved.layout.leaves())
            .filter_map(|pane| pane.served.clone());
        built.chain(unbuilt).collect()
    }

    /// The ids of this machine's sessions its server lists as stopped,
    /// failing.
    pub(super) fn failed_here(&self, cx: &App) -> Vec<String> {
        remote::get(cx)
            .and_then(|state| {
                state
                    .machines()
                    .iter()
                    .find(|machine| machine.saved.is_this_machine())
            })
            .map(|here| {
                here.sessions
                    .iter()
                    .filter(|info| here.status(info).is_some_and(|s| s.tone == Tone::Error))
                    .map(|info| info.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// This machine's detached sessions no workspace holds: a group of
    /// their own after the workspaces; while searching, those that match.
    /// Opening one adds the workspace of its folder.
    pub(super) fn other_folders_group(
        &self,
        detached: &[Detached],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let rows: Vec<&Detached> = detached
            .iter()
            .filter(|d| d.placement == Placement::Elsewhere)
            .filter(|d| query.is_empty() || d.at.title.to_lowercase().contains(&query))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let tip: SharedString = language::text(cx, "workspace.sidebar.other_folders_tip").into();
        let header = h_flex()
            .id("sidebar-other-folders")
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(8. / 16.))
            .pr_2()
            .gap_1p5()
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .child(Icon::new(IconName::Folder).xsmall().text_color(ui::muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::muted())
                    .child(language::text(cx, "workspace.sidebar.other_folders")),
            );
        let mut guide = v_flex()
            .flex_none()
            .ml(rems(10. / 16.))
            .pl(rems(4. / 16.))
            .border_l_1()
            .border_color(ui::border().opacity(0.6))
            .gap_px();
        for d in rows {
            guide = guide.child(self.detached_row(d, cx));
        }
        Some(v_flex().gap_px().child(header).child(guide))
    }

    /// One of this machine's detached sessions as a row.
    pub(super) fn detached_row(&self, d: &Detached, cx: &mut Context<Self>) -> Stateful<Div> {
        self.remote_session_row(
            format!("here-{}", d.at.session),
            d.at.clone(),
            d.status.clone(),
            Some(d.cwd.as_deref().unwrap_or_default()),
            cx,
        )
    }

    /// The pane of the tab following `machine`'s session `session`, if one
    /// does: for this machine, the local tab whose agent runs in it.
    pub(in super::super) fn remote_session_pane(
        &self,
        machine: &str,
        session: &str,
        cx: &App,
    ) -> Option<PaneId> {
        let here = machine == gentle_core::remote_machines::THIS_MACHINE;
        self.panes.iter().find_map(|(id, pane)| {
            let view = pane.session.as_ref()?.read(cx);
            let found = if here {
                view.served() == Some(session)
            } else {
                view.remote_session()
                    .is_some_and(|at| at.machine == machine && at.session == session)
            };
            found.then_some(*id)
        })
    }

    /// A machine as a 26 px row: its icon, name, connection dot and session
    /// count. A click selects it (⌘O then browses its folders) or, selected,
    /// unselects it; a right click opens it in Remote access. A connected
    /// server gets a `+` that starts a session there.
    fn machine_sidebar_row(
        &self,
        ix: usize,
        saved: &SavedMachine,
        connection: &MachineState,
        sessions: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let address = saved.address();
        let (status, why) = match connection {
            MachineState::Connecting => ("settings.remote.machines.connecting", None),
            MachineState::Connected => ("settings.remote.machines.connected", None),
            MachineState::Unreachable(why) => {
                ("settings.remote.machines.unreachable", Some(why.as_str()))
            }
            MachineState::Refused(why) => ("settings.remote.machines.refused", Some(why.as_str())),
        };
        let status = language::text(cx, status);
        // One highlight: the machine's row, unless the tab shown is one of
        // its sessions, whose row has it then.
        let selected = self.selected_machine.as_deref() == Some(saved.fingerprint.as_str())
            && self
                .shown_remote(cx)
                .is_none_or(|at| at.machine != saved.fingerprint);
        let tip: SharedString = match why {
            Some(why) => format!("{} · {status} · {address}\n{why}", saved.name),
            None => format!("{} · {status} · {address}", saved.name),
        }
        .into();
        let dot = match connection {
            MachineState::Connecting => {
                ui::spinner(gpui_kit::component::Size::XSmall, ui::muted()).into_any_element()
            }
            state => div()
                .size(rems(6. / 16.))
                .rounded_full()
                .bg(match state {
                    MachineState::Connected => ui::success(),
                    MachineState::Unreachable(_) => ui::warning(),
                    _ => ui::danger(),
                })
                .into_any_element(),
        };
        let can_start = *connection == MachineState::Connected;
        let fingerprint = saved.fingerprint.clone();
        h_flex()
            .id(("sidebar-machine", ix))
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(8. / 16.))
            .pr_2()
            .gap_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(ui::raised()))
            .when(!selected, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_machine = match this.selected_machine.take() {
                    Some(was) if was == fingerprint => None,
                    _ => Some(fingerprint.clone()),
                };
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.open_remote_access(window, cx)),
            )
            .child(
                Icon::new(if saved.is_server() {
                    IconName::Server
                } else {
                    IconName::Monitor
                })
                .xsmall()
                .text_color(ui::muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::muted())
                    .child(saved.name.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .size(rems(12. / 16.))
                    .items_center()
                    .justify_center()
                    .child(dot),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(ui::SIDEBAR_METADATA_SIZE))
                    .text_color(ui::faint())
                    .child(sessions.to_string()),
            )
            .when(can_start, |d| {
                d.child(self.machine_action(
                    ("sidebar-machine-new-session", ix),
                    language::text(cx, "workspace.machines.new_session"),
                    Some(saved.fingerprint.clone()),
                    cx,
                ))
            })
    }

    /// A `+`: with `new_session_on`, the folder explorer on that machine, to
    /// start a session in one of its folders; without, Remote access to add
    /// a machine.
    fn machine_action(
        &self,
        id: impl Into<ElementId>,
        tip: String,
        new_session_on: Option<String>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        h_flex()
            .id(id)
            .flex_none()
            .size(rems(22. / 16.))
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                match new_session_on.clone() {
                    Some(fingerprint) => this.open_remote_explorer(fingerprint, window, cx),
                    None => this.open_remote_access(window, cx),
                }
            }))
            .child(Icon::new(IconName::Plus).xsmall().text_color(ui::muted()))
    }

    /// The remote session the tab shown follows, if it does.
    fn shown_remote(&self, cx: &App) -> Option<SessionRef> {
        let pane = self.panes.get(&self.focused_pane()?)?;
        pane.session.as_ref()?.read(cx).remote_session().cloned()
    }

    /// One of a machine's sessions as a 26 px row: bright while a tab
    /// follows it, with what its agent does (working, waiting for you,
    /// stopped). A click shows that tab, or opens one; its × ends the
    /// session on that machine. One of this machine's, detached (`folder`:
    /// where it runs), shows it has no tab.
    fn remote_session_row(
        &self,
        key: String,
        at: SessionRef,
        status: Option<SessionStatus>,
        folder: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let pane = self.remote_session_pane(&at.machine, &at.session, cx);
        let open = pane.is_some();
        let shown = pane.is_some()
            && pane == self.focused_pane()
            && self.selected_machine.as_deref() == Some(at.machine.as_str());
        let what = status
            .as_ref()
            .map(|status| format!(" · {}", status.detail))
            .unwrap_or_default();
        let named = match folder.filter(|folder| !folder.is_empty()) {
            Some(folder) => format!("{}{what}\n{folder}", at.title),
            None => format!("{}{what}", at.title),
        };
        let tip: SharedString = language::text(
            cx,
            match (folder, open) {
                (Some(_), _) => "workspace.sidebar.detached_open",
                (None, true) => "workspace.machines.session_shown",
                (None, false) => "workspace.machines.session_open",
            },
        )
        .replace("{}", &named)
        .into();
        // The same slot as a tab's: a spinner while it works, an amber dot
        // while it waits for you, a red one once it stopped failing.
        let indicator = match status.as_ref().map(|status| status.tone) {
            Some(Tone::Working) => {
                super::expanded_agent_status(true, false, false, cx.reduce_motion())
            }
            Some(Tone::Waiting) => {
                super::expanded_agent_status(false, true, false, cx.reduce_motion())
            }
            Some(Tone::Error) => Some(super::failed_agent_status()),
            Some(Tone::Quiet) | None => None,
        };
        let title = at.title.clone();
        let close_tip: SharedString = match folder {
            Some(_) => {
                language::text(cx, "workspace.sidebar.detached_stop").replace("{}", &at.title)
            }
            None => language::text(cx, "workspace.machines.session_end")
                .replace("{title}", &at.title)
                .replace("{machine}", &at.machine_name),
        }
        .into();
        let (machine, session) = (at.machine.clone(), at.session.clone());
        h_flex()
            .id(SharedString::from(format!("sidebar-remote-session-{key}")))
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems((6. + INDENT - 14.) / 16.))
            .pr_2()
            .gap_1p5()
            .rounded_md()
            .group("sidebar-remote-session")
            .cursor_pointer()
            .when(shown, |d| d.bg(ui::raised()))
            .when(!shown, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx)
            }))
            .child(
                Icon::new(if folder.is_some() {
                    IconName::Unlink
                } else {
                    IconName::MessageSquare
                })
                .xsmall()
                .text_color(if open { ui::fg() } else { ui::muted() }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                    .text_color(if open { ui::fg() } else { ui::muted() })
                    .child(title),
            )
            .children(indicator)
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sidebar-close-remote-session-{key}"
                    )))
                    .flex_none()
                    .size(rems(18. / 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_color(ui::faint())
                    // The same space in every row, shown on hover.
                    .when(!shown, |d| {
                        d.invisible()
                            .group_hover("sidebar-remote-session", |s| s.visible())
                    })
                    .hover(|s| s.bg(ui::surface_hover()).text_color(ui::fg()))
                    .tooltip(move |window, cx| Tooltip::new(close_tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        cx.stop_propagation();
                        if let Err(why) = remote::close_session(&machine, &session, None, cx) {
                            window.push_notification(Notification::error(why), cx);
                        }
                    }))
                    .child(Icon::new(IconName::X).xsmall()),
            )
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::TestAppContext;
    use pi_rpc::remote::relay::SessionInfo;

    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use super::super::super::render::tests::drawn_workspace;
    use super::super::super::{Space, Tab, TabState};
    use super::{Placement, SavedMachine, SessionRef, remote};
    use crate::features::workspaces::{SavedPane, SavedTab};
    use crate::shared::pane::{PaneKind, PaneTree};
    use gentle_core::remote_machines::SshAddress;

    /// A folder for Remote access's files, removed after.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn listed(id: &str, cwd: &std::path::Path) -> SessionInfo {
        SessionInfo {
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..SessionInfo::named(id, id)
        }
    }

    /// A tab not built yet whose agent runs in this machine's server as
    /// `served`, in `root`.
    fn served_tab(id: usize, served: &str, root: &std::path::Path) -> Tab {
        Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: root.to_path_buf(),
                    path: None,
                    session: None,
                    title: Some(served.into()),
                    served: Some(served.into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        }
    }

    /// A machine's connection whose other end records each message sent.
    fn recorded() -> (
        pi_rpc::remote::Connection,
        std::sync::mpsc::Receiver<serde_json::Value>,
    ) {
        use std::io::BufRead as _;

        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into())
                .unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(theirs).lines() {
                let Ok(line) = line else { break };
                if let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) {
                    let _ = sent.send(message);
                }
            }
        });
        (connection, received)
    }

    /// The next `close` or `detach` sent, whichever comes first: how a tab
    /// lets go of its session. Sends go out on the connection's own thread:
    /// the wait is long enough for a loaded machine, and ends as one comes.
    fn let_go(received: &std::sync::mpsc::Receiver<serde_json::Value>) -> serde_json::Value {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match received.recv_timeout(left) {
                Ok(message) if matches!(message["type"].as_str(), Some("close" | "detach")) => {
                    return message;
                }
                Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        panic!("the tab sent neither close nor detach");
    }

    /// A `close` of a session no tab follows: whatever was sent before it
    /// on `machine`'s connection came first.
    fn mark(machine: &str, cx: &mut gpui_kit::VisualTestContext) -> serde_json::Value {
        cx.update(|_, cx| remote::close_session(machine, "mark", None, cx))
            .unwrap();
        serde_json::json!({"type": "close", "session": "mark"})
    }

    /// Closing a tab ends its agent in this machine's server, which keeps it
    /// running hidden for a while: no detached row, and reopening the tab
    /// follows the same session. "Leave running in background" only
    /// detaches: that session lists as detached.
    #[gpui_kit::test]
    fn closing_a_served_tab_ends_it_undoably_and_leaving_it_running_detaches_it(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-undo-close-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        let mut space = Space::new("app".into(), root.clone());
        space.tabs.push(served_tab(1, "closed", &root));
        space.tabs.push(served_tab(2, "kept", &root));
        // The tabs keep their session views without starting an agent.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let (connection, received) = recorded();
        let sessions = vec![listed("closed", &root), listed("kept", &root)];
        cx.update(|_, cx| remote::serve_this_machine(connection, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.ensure_tab_built(0, 0, window, cx);
                ws.ensure_tab_built(0, 1, window, cx);
                // Both run in the server: both offer to be left running.
                let tabs = &ws.spaces[0].tabs;
                assert!(tabs.iter().all(|tab| ws.tab_runs_on_server(tab, cx)));
            })
        });
        let detached = |cx: &mut gpui_kit::VisualTestContext| {
            workspace.update(cx, |ws, cx| {
                ws.detached_sessions(cx)
                    .into_iter()
                    .map(|d| (d.at.session, d.placement))
                    .collect::<Vec<_>>()
            })
        };
        // ×: the agent ends with an undo window, and lists nowhere.
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "closed", "undo": 300})
        );
        assert_eq!(detached(&mut cx), []);

        // ⇧⌘T: the tab comes back on the same session.
        let reopened = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reopen_closed(window, cx);
                let pane = ws.focused_pane().unwrap();
                let session = ws.panes[&pane].session.clone().unwrap();
                session.read(cx).served().map(str::to_string)
            })
        });
        assert_eq!(reopened.as_deref(), Some("closed"));

        // Left running: nothing ends, and it lists detached in its workspace.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let id = ws.spaces[0]
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab.leaves().into_iter().any(|pane| {
                            ws.pane_agent(pane, cx)
                                .is_some_and(|agent| agent.read(cx).served() == Some("kept"))
                        })
                    })
                    .unwrap()
                    .id;
                ws.leave_tab_running(0, id, window, cx);
            })
        });
        let mark = mark(gentle_core::remote_machines::THIS_MACHINE, &mut cx);
        assert_eq!(let_go(&received), mark);
        assert_eq!(
            detached(&mut cx),
            [("kept".to_string(), Placement::Workspace(0))]
        );
    }

    /// Another machine's server keeps a closed tab's session the same way:
    /// it ends with an undo window, and reopening follows it again.
    #[gpui_kit::test]
    fn closing_another_servers_tab_ends_it_undoably_and_reopening_follows_it(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-undo-remote-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        let hello = serde_json::json!({"type": "hello", "version": 1, "closeUndo": true});
        cx.update(|_, cx| remote::serve_machine(saved, connection, &hello, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "close", "session": "far", "undo": 300})
        );
        let reopened = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.reopen_closed(window, cx);
                let pane = ws.focused_pane().unwrap();
                let session = ws.panes[&pane].session.clone().unwrap();
                session.read(cx).remote_session().cloned()
            })
        });
        assert_eq!(reopened, Some(at));
    }

    /// A server from before the undo window stops an agent on any `close`:
    /// closing its tab only detaches, as it did then, and the session stays.
    #[gpui_kit::test]
    fn closing_a_tab_of_a_server_without_undo_only_detaches(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-no-undo-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // No inert backend: the tab follows the session (`attach`), as a
        // remote tab starts no agent here.
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@old").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        // Its hello says nothing about closing with undo.
        let hello = pi_rpc::remote::plain::hello();
        cx.update(|_, cx| remote::serve_machine(saved, connection, &hello, sessions, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                let index = ws.spaces[0].active;
                ws.close_tab(index, window, cx);
            })
        });
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );
        let listed = cx.update(|_, cx| {
            remote::get(cx)
                .unwrap()
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == fingerprint)
                .map(|machine| machine.sessions.len())
        });
        assert_eq!(listed, Some(1));
    }

    /// Another machine's server, which closes with undo, and its session
    /// `far` in a workspace rooted in `root`, with nothing to start here.
    fn far_session(
        cx: &mut TestAppContext,
        scratch: &Scratch,
    ) -> (
        gpui::Entity<super::super::super::Workspace>,
        gpui_kit::VisualTestContext,
        SessionRef,
        std::sync::mpsc::Receiver<serde_json::Value>,
    ) {
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // No inert backend: the tab follows the session (`attach`), as a
        // remote tab starts no agent here.
        let (workspace, mut cx) = drawn_workspace(cx, Space::new("app".into(), root), 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let at = SessionRef {
            machine: saved.fingerprint.clone(),
            machine_name: saved.name.clone(),
            session: "far".into(),
            title: "far".into(),
        };
        let (connection, received) = recorded();
        let sessions = vec![SessionInfo::named("far", "far")];
        let hello = serde_json::json!({"type": "hello", "version": 1, "closeUndo": true});
        cx.update(|_, cx| remote::serve_machine(saved, connection, &hello, sessions, cx));
        (workspace, cx, at, received)
    }

    /// Removing a workspace leaves the agents its servers run running,
    /// detached, as "Leave running in background" does: a built tab's and
    /// one not built yet. Nothing is closed.
    #[gpui_kit::test]
    fn removing_a_workspace_detaches_its_served_agents(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-remove-space-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx, at, from_far) = far_session(cx, &scratch);
        let other = scratch.0.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let (here, from_here) = recorded();
        let idle = vec![listed("idle", &other)];
        cx.update(|_, cx| remote::serve_this_machine(here, idle, cx));
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let index = ws.push_space(Some("other".into()), other.clone());
                ws.switch_workspace(index, window, cx);
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
                ws.spaces[index].tabs.push(served_tab(99, "idle", &other));
                ws.delete_workspace(index, window, cx);
            })
        });
        assert_eq!(
            let_go(&from_far),
            serde_json::json!({"type": "detach", "session": "far"})
        );
        let mark = mark(gentle_core::remote_machines::THIS_MACHINE, &mut cx);
        assert_eq!(let_go(&from_here), mark);
    }

    /// Moving a served tab to another workspace, and quitting (the window's
    /// close quits too), never close its agent: the tab keeps following it,
    /// and quitting only lets go of it, which runs on.
    #[gpui_kit::test]
    fn moving_or_quitting_never_closes_a_served_tab(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-quit-served-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let (workspace, mut cx, at, received) = far_session(cx, &scratch);
        let other = scratch.0.join("other");
        std::fs::create_dir_all(&other).unwrap();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let index = ws.push_space(Some("other".into()), other.clone());
                ws.on_open_remote_session(&remote::OpenSession(at.clone()), window, cx);
                let pane = ws.focused_pane().unwrap();
                let agent = ws.pane_agent(pane, cx).unwrap();
                let id = ws.spaces[0].tabs[ws.spaces[0].active].id;
                ws.move_tab_to_workspace(id, index, window, cx);
                // The same agent, still following the session.
                let moved = ws.spaces[index].tabs[0].leaves();
                assert_eq!(ws.pane_agent(moved[0], cx), Some(agent.clone()));
                assert_eq!(agent.read(cx).remote_session(), Some(&at));
            })
        });
        drop(workspace);
        cx.quit();
        assert_eq!(
            let_go(&received),
            serde_json::json!({"type": "detach", "session": "far"})
        );
    }

    #[gpui_kit::test]
    fn this_machine_s_sessions_list_once_under_workspaces_and_machines_hides(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-detached-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // A tab not built yet follows `held`.
        let mut space = Space::new("app".into(), root.clone());
        space.tabs.push(Tab {
            id: 1,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: root.clone(),
                    path: None,
                    session: None,
                    title: Some("held".into()),
                    served: Some("held".into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| remote::load(Some(store), Some(dir), false, cx));
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into())
                .unwrap();
        let sessions = vec![
            listed("held", &root),
            listed("loose", &root.join("src")),
            listed("stray", &scratch.0.join("elsewhere")),
        ];
        cx.update(|_, cx| remote::serve_this_machine(connection, sessions, cx));

        workspace.update(&mut cx, |ws, cx| {
            // Only this machine: no Machines section.
            assert!(ws.machines_section(cx).is_none());
            let detached: Vec<_> = ws
                .detached_sessions(cx)
                .into_iter()
                .map(|d| (d.at.session, d.placement))
                .collect();
            assert_eq!(
                detached,
                [
                    ("loose".to_string(), Placement::Workspace(0)),
                    ("stray".to_string(), Placement::Elsewhere),
                ]
            );
            // Each session once among the tabs and the detached ones.
            let mut titles: Vec<_> = ws
                .palette_tabs(cx)
                .into_iter()
                .map(|tab| (tab.title, tab.detached.is_some()))
                .collect();
            titles.sort();
            assert_eq!(
                titles,
                [
                    ("held".to_string(), false),
                    ("loose".to_string(), true),
                    ("stray".to_string(), true),
                ]
            );
        });
    }
}
