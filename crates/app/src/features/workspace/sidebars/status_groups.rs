//! The Workspaces list grouped by what its agents do (Group by: Status):
//! up to three sections — Needs you, Working, Idle — across every
//! machine, this computer's workspaces and the other machines' sessions
//! mixed, every remote row tagged with where it runs. Each section
//! carries its count; a header folds its section and the folded state
//! is saved. Rows keep their own components: a workspace its row with
//! its tabs, a session the Machines section's row, only placed in its
//! section and tagged. Sections with no row stay hidden, and while the
//! pointer is over the sidebar nothing moves ([`FrozenView`]).

use super::machines::{Detached, RemoteTag};
use super::*;
use crate::features::workspace::workspace_group;
use crate::shared::language;
use gentle_core::remote_machines::Placement;
use gentle_core::workspace_groups::{GroupStatus, GroupedItem, GroupedSection};

impl Workspace {
    /// The grouped sections as the sidebar draws them, and how many of
    /// their rows the search leaves. A folded section keeps its header
    /// and count; while searching every section opens, so no match can
    /// hide behind a fold.
    pub(super) fn status_groups(
        &self,
        detached: &[Detached],
        cx: &mut Context<Self>,
    ) -> (Vec<Div>, usize) {
        let searching = self.searching(cx);
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let spaces = self.sidebar_spaces_in(&self.fresh_workspace_order(cx), cx);
        let sections = self.drawn_group_sections(cx);
        let machines = self.grouped_machines(cx);
        let folded = workspace_group::folded(cx);
        let mut matches = 0;
        let mut drawn: Vec<Div> = Vec::new();
        for section in &sections {
            // A folded section keeps only its header; the search opens
            // every section that has a match.
            if folded.contains(&section.status) && !searching {
                drawn.push(
                    v_flex()
                        .gap_px()
                        .child(self.section_header(section, true, cx)),
                );
                continue;
            }
            let mut items: Vec<AnyElement> = Vec::new();
            for &item in &section.items {
                match item {
                    // A row carries its workspace's index in the saved
                    // list, so a frozen section keeps its workspaces
                    // while the fresh order changes behind the pointer.
                    GroupedItem::Space(index) => {
                        let Some(mut space) =
                            spaces.iter().find(|space| space.index == index).cloned()
                        else {
                            continue;
                        };
                        let named = space.name.to_lowercase().contains(&query);
                        space.tabs = self.accordion_tab_count(index, cx);
                        let tabs = self.accordion_tabs(index, cx);
                        let sessions: Vec<&Detached> = detached
                            .iter()
                            .filter(|d| d.placement == Placement::Workspace(index))
                            .filter(|d| {
                                !searching || named || d.at.title.to_lowercase().contains(&query)
                            })
                            .collect();
                        if searching && tabs.is_empty() && sessions.is_empty() && !named {
                            continue;
                        }
                        matches += 1;
                        let open = searching || self.sidebar_space_listed(index);
                        items.push(
                            self.space_row(
                                &space,
                                Some(open),
                                "status-group-space",
                                workspace_group::choice(cx).workspaces_draggable(),
                                cx,
                            )
                            .into_any_element(),
                        );
                        if open {
                            items.push(
                                self.accordion_guide(index, &tabs, &sessions, searching, cx)
                                    .into_any_element(),
                            );
                        }
                    }
                    // A row carries its session's position in its
                    // machine's server order, the same identity a frozen
                    // section keeps while the fresh order changes.
                    GroupedItem::Session { machine, session } => {
                        let Some(machine) = machines.get(machine) else {
                            continue;
                        };
                        let Some(session) = machine.sessions.get(session) else {
                            continue;
                        };
                        let named = query.is_empty()
                            || machine.saved.name.to_lowercase().contains(&query)
                            || session.at.title.to_lowercase().contains(&query);
                        if searching && !named {
                            continue;
                        }
                        matches += 1;
                        items.push(
                            self.remote_session_row(
                                format!("group-{}-{}", session.at.machine, session.at.session),
                                session.at.clone(),
                                session.status.clone(),
                                None,
                                Some(RemoteTag {
                                    server: machine.saved.is_server(),
                                    name: machine.saved.name.clone().into(),
                                }),
                                cx,
                            )
                            .into_any_element(),
                        );
                    }
                }
            }
            if items.is_empty() {
                continue;
            }
            drawn.push(
                v_flex()
                    .gap_px()
                    .child(self.section_header(section, false, cx))
                    .children(items),
            );
        }
        (drawn, matches)
    }

    /// A section's header, like the sidebar's other section headers: its
    /// chevron, its name and its count. A click folds or unfolds the
    /// section, saved in the app's settings.
    fn section_header(
        &self,
        section: &GroupedSection,
        folded: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let status = section.status;
        let count: SharedString = section.items.len().to_string().into();
        let tip: SharedString = language::text(cx, "workspace.sidebar.group.fold_tip").into();
        h_flex()
            .id(SharedString::from(format!("status-group-{}", status.id())))
            .flex_none()
            .w_full()
            .px_2()
            .pt_3()
            .pb_1()
            .gap_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                workspace_group::toggle_folded(status, cx);
                cx.notify();
            }))
            .child(
                Icon::new(if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall()
                .text_color(ui::faint()),
            )
            .child(ui::section_label(language::text(
                cx,
                match status {
                    GroupStatus::NeedsYou => "workspace.sidebar.group.needs_you",
                    GroupStatus::Working => "workspace.sidebar.group.working",
                    GroupStatus::Idle => "workspace.sidebar.group.idle",
                },
            )))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(ui::SIDEBAR_METADATA_SIZE))
                    .text_color(ui::faint())
                    .child(count),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Space;
    use super::super::super::Tab;
    use super::super::super::Workspace;
    use super::super::super::tab_panel::tests::with_workspace;
    use super::{GroupStatus, GroupedItem};
    use crate::features::workspace::{workspace_group, workspace_order};
    use crate::shared::pane::PaneKind;
    use gentle_core::workspace_groups::WorkspaceGroupBy;
    use gentle_core::workspaces::WorkspaceOrder;
    use gpui_kit::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// A folder for the workspace, removed after.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The sections the sidebar draws, as (status, rows) pairs.
    fn drawn(
        workspace: &gpui::Entity<Workspace>,
        cx: &TestAppContext,
    ) -> Vec<(GroupStatus, Vec<GroupedItem>)> {
        cx.read(|cx| {
            workspace
                .read(cx)
                .drawn_group_sections(cx)
                .into_iter()
                .map(|section| (section.status, section.items))
                .collect()
        })
    }

    /// While the pointer is over the sidebar the sections freeze, and a
    /// frozen section keeps the workspaces it froze with: a background
    /// reply changes only the fresh order, so the workspace a frozen
    /// row shows never changes under the pointer. Leaving applies the
    /// fresh sections again.
    #[gpui_kit::test]
    fn a_frozen_section_keeps_its_workspaces_through_an_activity_change(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-frozen-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // Last activity draws them needs (30), new (20), old (10): the
        // saved order is not the drawn one.
        let spaces = vec![
            Space::new("needs".into(), root.clone()),
            Space::new("old".into(), root.clone()),
            Space::new("new".into(), root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        // A waiting pane in "needs"; the other two are idle.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                        let panes: Vec<_> =
                            ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                        let pane = ws.panes.get_mut(&panes[0]).unwrap();
                        pane.needs_you = true;
                        ws.spaces[0].last_active = 30;
                        ws.spaces[1].last_active = 10;
                        ws.spaces[2].last_active = 20;
                    });
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // The pointer over the sidebar freezes what is drawn: Needs you
        // holds "needs", Idle "new" then "old".
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx))
                })
                .unwrap();
        });
        // A background reply in "old" changes only the fresh order: it
        // becomes old, needs, new. Each frozen section still shows the
        // workspaces it froze with.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, _| ws.spaces[1].last_active = 40);
                })
                .unwrap();
        });
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![
                vec!["needs".to_string()],
                vec!["new".to_string(), "old".to_string()],
            ],
            "the frozen sections keep the workspaces they froze with"
        );
        // Leaving applies the fresh sections again: "old" moved to the
        // front of the idle stamp order.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(false, cx))
                })
                .unwrap();
        });
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![
                vec!["needs".to_string()],
                vec!["old".to_string(), "new".to_string()],
            ],
            "leaving applies the fresh order"
        );
    }

    /// The sections the sidebar draws, as the names of the workspaces
    /// each row shows.
    fn drawn_names(workspace: &gpui::Entity<Workspace>, cx: &TestAppContext) -> Vec<Vec<String>> {
        cx.read(|cx| {
            let ws = workspace.read(cx);
            let entries = ws.sidebar_spaces(cx);
            ws.drawn_group_sections(cx)
                .iter()
                .map(|section| {
                    section
                        .items
                        .iter()
                        .filter_map(|item| match item {
                            GroupedItem::Space(index) => entries
                                .iter()
                                .find(|space| space.index == *index)
                                .map(|space| space.name.to_string()),
                            GroupedItem::Session { .. } => None,
                        })
                        .collect()
                })
                .collect()
        })
    }

    /// The sections group this computer's workspaces by what their
    /// agents do: one waiting for you or failed needs you, one working
    /// works, the rest is idle; the empty sections stay hidden, and
    /// inside a section the rows follow the workspace order, frozen
    /// while the pointer is over the sidebar.
    #[gpui_kit::test]
    fn the_sections_group_this_computers_workspaces(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        let spaces = vec![
            Space::new("needs".into(), root.clone()),
            Space::new("working".into(), root.clone()),
            Space::new("idle".into(), root.clone()),
            Space::new("idle-newer".into(), root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        // A pane in each of the first two workspaces: one waiting for
        // you, one working; the last two have none, so they are idle, the
        // one opened last first under Last activity.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        for at in 0..2 {
                            ws.switch_workspace(at, window, cx);
                            ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                            let panes: Vec<_> =
                                ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                            let pane = ws.panes.get_mut(&panes[0]).unwrap();
                            pane.running = at == 1;
                            pane.needs_you = at == 0;
                        }
                        ws.spaces[0].last_active = 30;
                        ws.spaces[1].last_active = 40;
                        ws.spaces[2].last_active = 10;
                        ws.spaces[3].last_active = 20;
                    });
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        // Manual (the default order): Needs you holds the waiting
        // workspace, Working the running one, Idle the other two in the
        // drawn order.
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![GroupedItem::Space(0)]),
                (GroupStatus::Working, vec![GroupedItem::Space(1)]),
                (
                    GroupStatus::Idle,
                    vec![GroupedItem::Space(2), GroupedItem::Space(3)]
                ),
            ]
        );
        // Last activity orders the section's rows by the same stamp: the
        // workspace last opened first. A row carries its workspace's
        // saved index, whatever its drawn position.
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![GroupedItem::Space(0)]),
                (GroupStatus::Working, vec![GroupedItem::Space(1)]),
                (
                    GroupStatus::Idle,
                    vec![GroupedItem::Space(3), GroupedItem::Space(2)]
                ),
            ]
        );
        // While the pointer is over the sidebar the sections freeze: an
        // agent's state changing behind the freeze's back doesn't move
        // the rows until it leaves.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx))
                })
                .unwrap();
        });
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, _| {
                        let panes: Vec<_> =
                            ws.spaces[1].tabs.iter().flat_map(Tab::leaves).collect();
                        let pane = ws.panes.get_mut(&panes[0]).unwrap();
                        pane.running = false;
                        pane.needs_you = true;
                    });
                })
                .unwrap();
        });
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![GroupedItem::Space(0)]),
                (GroupStatus::Working, vec![GroupedItem::Space(1)]),
                (
                    GroupStatus::Idle,
                    vec![GroupedItem::Space(3), GroupedItem::Space(2)]
                ),
            ],
            "frozen under the pointer: the running workspace still works"
        );
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(false, cx))
                })
                .unwrap();
        });
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (
                    GroupStatus::NeedsYou,
                    vec![GroupedItem::Space(1), GroupedItem::Space(0)]
                ),
                (
                    GroupStatus::Idle,
                    vec![GroupedItem::Space(3), GroupedItem::Space(2)]
                ),
            ],
            "leaving applies the fresh sections again"
        );
        // A setting change applies at once, even under the pointer.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx))
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_changed(cx))
                })
                .unwrap();
        });
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (
                    GroupStatus::NeedsYou,
                    vec![GroupedItem::Space(0), GroupedItem::Space(1)]
                ),
                (
                    GroupStatus::Idle,
                    vec![GroupedItem::Space(2), GroupedItem::Space(3)]
                ),
            ]
        );
    }
}

/// The other machines' sessions in the sections: these tests talk to a
/// machine over a socket pair, which the test build only offers on Unix
/// (as the Machines section's own tests).
#[cfg(all(test, unix))]
mod remote_tests {
    use super::super::super::Space;
    use super::super::super::Workspace;
    use super::super::super::render::tests::drawn_workspace;
    use super::{GroupStatus, GroupedItem};
    use crate::features::remote::{self, SavedMachine};
    use crate::features::workspace::{workspace_group, workspace_order};
    use gentle_core::remote_machines::TailnetAddress;
    use gentle_core::workspace_groups::WorkspaceGroupBy;
    use gentle_core::workspaces::WorkspaceOrder;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::{Activity as Wire, SessionInfo};

    /// A folder for the workspace and the stores, removed after.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A machine's connection whose other end keeps reading what the app
    /// sends, so it never looks closed.
    fn open_connection() -> pi_rpc::remote::Connection {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            for line in std::io::BufReader::new(theirs).lines() {
                if line.is_err() {
                    break;
                }
            }
        });
        pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "here".into())
            .unwrap()
    }

    /// A connection pair over TCP the machine can read from: the app's
    /// end, and the peer the test plays the machine's server on.
    fn server_pair() -> (pi_rpc::remote::Connection, pi_rpc::remote::Connection) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        (
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Tcp(ours), "here".into())
                .unwrap(),
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Tcp(theirs), "server".into())
                .unwrap(),
        )
    }

    /// Draw until `ready` holds: the machine answers over a real socket,
    /// so its reader needs the loop to run.
    fn redraw_until(
        cx: &mut VisualTestContext,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            if ready(cx) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the machine never answered"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The sections the sidebar draws, as (status, rows) pairs.
    fn drawn(
        workspace: &gpui::Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Vec<(GroupStatus, Vec<GroupedItem>)> {
        workspace.read_with(cx, |ws, cx| {
            ws.drawn_group_sections(cx)
                .into_iter()
                .map(|section| (section.status, section.items))
                .collect()
        })
    }

    fn working(
        workspace: &gpui::Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Vec<GroupedItem> {
        drawn(workspace, cx)
            .into_iter()
            .find(|(status, _)| *status == GroupStatus::Working)
            .unwrap()
            .1
    }

    /// The sections mix this computer's workspaces and the other
    /// machines' sessions: a waiting session needs you, a running one
    /// works, the rest is idle; the empty sections stay hidden, and
    /// inside a section the rows follow the workspace order (the
    /// machine's server order under Manual, the same activity stamp
    /// under Last activity), frozen while the pointer is over the
    /// sidebar.
    #[gpui_kit::test]
    fn the_sections_mix_local_workspaces_and_remote_sessions(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            let saved = SavedMachine::over_tailnet(
                &TailnetAddress::parse("tailscale://127.0.0.1").unwrap(),
            );
            let session = |id: &str, activity: Option<Wire>, since: Option<u64>| SessionInfo {
                activity,
                since,
                ..SessionInfo::named(id, id)
            };
            remote::serve_machine(
                saved,
                open_connection(),
                &pi_rpc::remote::plain::hello(),
                vec![
                    session("idle", None, None),
                    // The server lists the older working session first.
                    session("working-older", Some(Wire::Working), Some(400)),
                    session("waiting", Some(Wire::Waiting), Some(50)),
                    session("working-newer", Some(Wire::Working), Some(900)),
                ],
                cx,
            );
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
        });
        // Manual (the default order): Needs you holds the waiting
        // session, Working the two working ones in the server's order,
        // Idle this computer's workspace then the machine's idle session.
        // The workspace has no live agents, so it counts as idle.
        assert_eq!(
            drawn(&workspace, &mut cx),
            vec![
                (
                    GroupStatus::NeedsYou,
                    vec![GroupedItem::Session {
                        machine: 0,
                        session: 2
                    }]
                ),
                (
                    GroupStatus::Working,
                    vec![
                        GroupedItem::Session {
                            machine: 0,
                            session: 1
                        },
                        GroupedItem::Session {
                            machine: 0,
                            session: 3
                        },
                    ]
                ),
                (
                    GroupStatus::Idle,
                    vec![
                        GroupedItem::Space(0),
                        GroupedItem::Session {
                            machine: 0,
                            session: 0
                        },
                    ]
                ),
            ]
        );
        // Last activity merges by the same stamp: the working session
        // that began newest first, the older one after it.
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_changed(cx));
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 3
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
            ]
        );
        // While the pointer is over the sidebar the sections freeze: a
        // change behind the freeze's back doesn't move the rows until it
        // leaves.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 3
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
            ],
            "frozen under the pointer: the activity order"
        );
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 3
                },
            ],
            "leaving applies the fresh order again"
        );
        // A setting change applies at once, even under the pointer.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_changed(cx));
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 3
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
            ]
        );
    }

    /// While the pointer is over the sidebar the sections freeze, and a
    /// frozen section keeps the sessions it froze with: a `since` change
    /// behind the freeze's back changes only the fresh order, so the
    /// session a frozen row shows never changes under the pointer. A row
    /// carries its session's position in its machine's server order,
    /// never a place in the fresh merge. Leaving applies the fresh
    /// order again.
    #[gpui_kit::test]
    fn a_frozen_section_keeps_its_sessions_through_a_since_change(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-frozen-remote-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let space = Space::new("app".into(), scratch.0.clone());
        let (workspace, mut cx) = drawn_workspace(cx, space, 1280., 1.);
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        let saved =
            SavedMachine::over_tailnet(&TailnetAddress::parse("tailscale://127.0.0.1").unwrap());
        let fingerprint = saved.fingerprint.clone();
        let session = |id: &str, since: Option<u64>| SessionInfo {
            activity: Some(Wire::Working),
            since,
            ..SessionInfo::named(id, id)
        };
        let hello = pi_rpc::remote::plain::hello();
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            // The server lists the newer working session first.
            remote::serve_machine(
                saved,
                open_connection(),
                &hello,
                vec![
                    session("working-newer", Some(900)),
                    session("working-older", Some(400)),
                ],
                cx,
            );
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        // Last activity draws the newer session first; the rows keep
        // their places in the server's order as their identity.
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 0
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
            ]
        );
        // The pointer over the sidebar freezes what is drawn.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(true, cx));
        // The server relists over a live connection: the older session
        // began working newest now, so the fresh order flips.
        let (machine_end, server) = server_pair();
        cx.update(|_, cx| remote::reconnect(&fingerprint, Some(machine_end), &hello, cx));
        server
            .send(&serde_json::json!({"type":"sessions","sessions":[
                {"id":"working-newer","title":"working-newer","state":"working","since":900},
                {"id":"working-older","title":"working-older","state":"working","since":1000}
            ]}))
            .unwrap();
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |_, cx| {
                remote::get(cx).unwrap().machines().iter().any(|machine| {
                    machine.saved.fingerprint == fingerprint
                        && machine.sessions.iter().any(|listed| {
                            listed.id == "working-older" && listed.since == Some(1000)
                        })
                })
            })
        });
        // The frozen section still shows the sessions it froze with, in
        // the order it froze them in.
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 0
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
            ],
            "the frozen section keeps the sessions it froze with"
        );
        // Leaving applies the fresh order: the older session first now.
        workspace.update(&mut cx, |ws, cx| ws.workspace_order_hover(false, cx));
        assert_eq!(
            working(&workspace, &mut cx),
            vec![
                GroupedItem::Session {
                    machine: 0,
                    session: 1
                },
                GroupedItem::Session {
                    machine: 0,
                    session: 0
                },
            ],
            "leaving applies the fresh order"
        );
    }
}
