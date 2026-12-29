//! The workspaces on other machines in the compact rail: the tiles the
//! rail has for this computer's, over the same model and actions as the
//! expanded sidebar's Machines section. What a machine runs outside its
//! workspaces shows only there.

use super::super::badge::Mark;
use super::compact::{
    GROUP_GAP, SESSION_HEIGHT, TILE_HEIGHT, TILE_WIDTH, compact_agent_status, compact_count,
};
use super::machine_spaces::MachineList;
use super::*;
use crate::features::remote::{self, MachineState, SavedMachine, SessionRef};
use crate::features::workspaces::SavedMachineWorkspace;
use gentle_core::remote_machines::{self as machines, Tone};

/// How much a tile and its rows fade while their machine is away.
const AWAY: f32 = 0.45;

/// What a click on a row opens.
#[derive(Clone)]
enum Opens {
    Session(SessionRef),
    /// A shell open in a pane.
    Shell(PaneId),
    /// A shell of this machine and id, open in none.
    DetachedShell(String, String),
}

/// One session or shell under a tile.
struct RailRow {
    title: String,
    tone: Option<Tone>,
    /// A run ended in its tab, unseen.
    done: bool,
    shown: bool,
    opens: Opens,
}

impl RailRow {
    fn color(&self) -> Hsla {
        match self.tone {
            Some(Tone::Waiting) => ui::warning(),
            Some(Tone::Working) => ui::accent(),
            Some(Tone::Error) => ui::danger(),
            _ if self.done => ui::success(),
            Some(Tone::Asleep) => ui::faint(),
            _ if self.shown => ui::fg(),
            _ => ui::muted(),
        }
    }
}

impl Workspace {
    /// A line, then each machine's workspaces in the expanded sidebar's
    /// order; nothing while there is none to show. A machine folded there
    /// keeps its own out of the rail too.
    pub(super) fn compact_machine_spaces(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(state) = remote::get(cx) else {
            return Vec::new();
        };
        let open = self.open_relay_terminals(cx);
        let listed: Vec<_> = state
            .machines()
            .iter()
            .filter(|machine| machines::in_machines(&machine.saved))
            .enumerate()
            .filter(|(_, machine)| {
                !self
                    .machine_spaces
                    .folded
                    .contains(&machine.saved.fingerprint)
            })
            .map(|(m, machine)| {
                let fingerprint = machine.saved.fingerprint.as_str();
                let open = open.get(fingerprint).map_or(&[][..], Vec::as_slice);
                let listing = self.machine_listing(machine, open);
                let (spaces, _) = self.split_by_machine_space(fingerprint, listing, cx);
                let connected = machine.state == MachineState::Connected;
                (m, machine.saved.clone(), connected, spaces)
            })
            .collect();
        let mut tiles = Vec::new();
        for (m, saved, connected, spaces) in listed {
            for (w, (space, inside)) in spaces.into_iter().enumerate() {
                let rows = self.compact_machine_rows(&saved, inside, cx);
                self.compact_machine_space((m, w), &saved, space, rows, connected, &mut tiles, cx);
            }
        }
        if !tiles.is_empty() {
            let line = div()
                .flex_none()
                .mt(rems(GROUP_GAP / 16.))
                .w(rems(TILE_WIDTH / 16.))
                .h_px()
                .bg(ui::border());
            tiles.insert(0, line.into_any_element());
        }
        tiles
    }

    /// `inside` as rows: its sessions, then its shells.
    fn compact_machine_rows(
        &self,
        saved: &SavedMachine,
        inside: MachineList,
        cx: &App,
    ) -> Vec<RailRow> {
        let sessions = inside.sessions.into_iter().map(|session| {
            let at = session.at(saved);
            let pane = self.remote_session_pane(&at.machine, &at.session, cx);
            let detail = session
                .status
                .as_ref()
                .map(|status| format!(" · {}", status.detail))
                .unwrap_or_default();
            RailRow {
                title: format!("{}{detail}", at.title),
                tone: session.status.as_ref().map(|status| status.tone),
                done: self.finished_unseen(pane),
                shown: self.remote_session_shown(&at, pane),
                opens: Opens::Session(at),
            }
        });
        let shell = |title: String, shown, opens| RailRow {
            title,
            tone: None,
            done: false,
            shown,
            opens,
        };
        let open = inside.open.into_iter().map(|(pane, title)| {
            let shown = self.focused_pane() == Some(pane);
            shell(title.to_string(), shown, Opens::Shell(pane))
        });
        let detached = inside.detached.into_iter().map(|info| {
            let title = format!("{} · {}", info.cwd, info.terminal);
            let opens = Opens::DetachedShell(saved.fingerprint.clone(), info.terminal);
            shell(title, false, opens)
        });
        sessions.chain(open).chain(detached).collect()
    }

    /// One workspace's tile and, unfolded, its rows and its `+`.
    #[allow(clippy::too_many_arguments)]
    fn compact_machine_space(
        &self,
        (m, w): (usize, usize),
        saved: &SavedMachine,
        space: SavedMachineWorkspace,
        rows: Vec<RailRow>,
        connected: bool,
        tiles: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let open = space.sidebar_expanded;
        let current = rows.iter().any(|row| row.shown);
        let mark = Mark::machine(&space);
        let color = mark.hue();
        let name = format!("{} · {}", space.name, saved.name);
        // Folded, it names its rows on hover and carries their state.
        let tip: SharedString = std::iter::once(format!("{name}\n{}", space.root))
            .chain(
                rows.iter()
                    .filter(|_| !open)
                    .map(|row| format!("· {}", row.title)),
            )
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let tone = machines::folder_tone(rows.iter().filter_map(|row| row.tone));
        let done = rows.iter().any(|row| row.done);
        // The tile has no room for a name: its field floats beside it.
        let rename = self.renaming_machine_space(&space).then(|| {
            div().absolute().top_0().left(rems(TILE_WIDTH / 16.)).child(
                deferred(
                    anchored().snap_to_window_with_margin(px(8.)).child(
                        h_flex()
                            .debug_selector(move || format!("compact-machine-rename-{m}-{w}"))
                            .occlude()
                            .ml_2()
                            .w(rems(220. / 16.))
                            .p_1()
                            .rounded_md()
                            .bg(ui::popover_bg())
                            .border_1()
                            .border_color(ui::border())
                            .child(self.machine_space_rename_input(cx)),
                    ),
                )
                .with_priority(1),
            )
        });
        let (machine, root) = (space.machine, space.root);
        let tile = h_flex()
            .id(SharedString::from(format!(
                "compact-machine-workspace-{m}-{w}"
            )))
            .debug_selector(move || format!("compact-machine-workspace-{m}-{w}"))
            .role(Role::Button)
            .aria_label(name)
            .aria_description(super::folder_description(&root, tone, cx))
            .aria_expanded(open)
            .aria_toggled(current.into())
            .relative()
            .mt(rems(GROUP_GAP / 16.))
            .w(rems(TILE_WIDTH / 16.))
            .h(rems(TILE_HEIGHT / 16.))
            .flex_none()
            .justify_center()
            .rounded_md()
            .when(!connected, |d| d.opacity(AWAY))
            .bg(color.opacity(0.12))
            .border_1()
            .border_color(if current {
                color
            } else {
                gpui_kit::transparent_black()
            })
            .hover(|d| d.bg(ui::surface_hover()))
            .cursor_pointer()
            .when(rename.is_none() && !self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click({
                let (machine, root) = (machine.clone(), root.clone());
                cx.listener(move |this, _, _, cx| this.toggle_machine_space(&machine, &root, cx))
            })
            .on_mouse_down(MouseButton::Right, {
                let (machine, root) = (machine.clone(), root.clone());
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_machine_space_menu(&machine, &root, event.position, window, cx);
                })
            })
            .child(mark.glyph(11., 2, color))
            .children(rename)
            .when(!open, |d| {
                d.children(compact_agent_status(
                    tone == Some(Tone::Working),
                    tone == Some(Tone::Waiting),
                    done,
                    cx.reduce_motion(),
                ))
            })
            .when(!open && !rows.is_empty(), |d| {
                let tone = match tone {
                    Some(Tone::Waiting) => ui::warning(),
                    Some(Tone::Working) => ui::accent(),
                    Some(Tone::Error) => ui::danger(),
                    _ if done => ui::success(),
                    _ => ui::muted(),
                };
                d.child(compact_count(rows.len(), tone))
            })
            .test_support();
        tiles.push(tile.into_any_element());
        if !open {
            return;
        }
        let empty = rows.is_empty();
        let sessions = rows
            .iter()
            .filter(|row| matches!(row.opens, Opens::Session(_)))
            .count();
        for (n, row) in rows.into_iter().enumerate() {
            let number = n + 1;
            let key = if n < sessions {
                format!("compact-machine-session-{m}-{w}-{n}")
            } else {
                format!("compact-machine-terminal-{m}-{w}-{}", n - sessions)
            };
            let tip = format!("{} · {number} · {}", space.name, row.title);
            let row = self.compact_machine_row(key, tip.into(), number, row, cx);
            tiles.push(
                row.when(!connected, |d| d.opacity(AWAY))
                    .test_support()
                    .into_any_element(),
            );
        }
        // As a local workspace: the current one's, or an empty one's.
        if !connected || !(empty || current) {
            return;
        }
        let label = language::text(cx, "workspace.sidebar.new_agent_or_terminal_short");
        let tip = label.clone();
        tiles.push(
            h_flex()
                .id(SharedString::from(format!(
                    "compact-machine-new-session-{m}-{w}"
                )))
                .debug_selector(move || format!("compact-machine-new-session-{m}-{w}"))
                .role(Role::Button)
                .aria_label(label)
                .mt_px()
                .w(rems(TILE_WIDTH / 16.))
                .h(rems(SESSION_HEIGHT / 16.))
                .flex_none()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(ui::surface_hover()))
                .when(!self.popups_open(), |d| {
                    d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_machine_space_add_menu(
                            &machine,
                            &root,
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                // Lets a screen reader click it (see `parts.rs`).
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Icon::new(IconName::Plus).small().text_color(ui::muted()))
                .test_support()
                .into_any_element(),
        );
    }

    /// One session or shell: its icon and number, in the color of its state.
    fn compact_machine_row(
        &self,
        key: String,
        tip: SharedString,
        number: usize,
        row: RailRow,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let color = row.color();
        let icon = match row.opens {
            Opens::Session(_) => PaneKind::Agent.icon(),
            _ => PaneKind::Terminal.icon(),
        };
        let opens = row.opens;
        h_flex()
            .id(SharedString::from(key.clone()))
            .debug_selector(move || key.clone())
            .role(Role::Button)
            .aria_label(row.title)
            .aria_toggled(row.shown.into())
            .relative()
            .mt_px()
            .w(rems(TILE_WIDTH / 16.))
            .h(rems(SESSION_HEIGHT / 16.))
            .flex_none()
            .gap_px()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(row.shown, |d| d.bg(ui::raised()))
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .child(Icon::new(icon).xsmall().text_color(color))
            .child(
                div()
                    .text_xs()
                    .font_family(ui::mono())
                    .text_color(color)
                    .child(number.to_string()),
            )
            .children(compact_agent_status(
                row.tone == Some(Tone::Working),
                row.tone == Some(Tone::Waiting),
                row.done,
                cx.reduce_motion(),
            ))
            .on_click(cx.listener(move |this, _, window, cx| match opens.clone() {
                Opens::Session(at) => {
                    this.on_open_remote_session(&remote::OpenSession(at), window, cx)
                }
                Opens::Shell(pane) => this.show_open_terminal(pane, window, cx),
                Opens::DetachedShell(machine, id) => this.open_relay_terminal(
                    &machine,
                    remote::StartTerminal::Attach(id),
                    None,
                    window,
                    cx,
                ),
            }))
    }
}
