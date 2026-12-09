//! The Workspaces list grouped by what its agents do (Group by: Status):
//! up to three sections — Needs you, Working, Idle — across every
//! machine, this computer's workspaces and the other machines' sessions
//! mixed, every remote row tagged with where it runs. Each section
//! carries its count; a header folds its section and the folded state
//! is saved. Rows keep their own components: a workspace its row with
//! its tabs, a session the Machines section's row, only placed in its
//! section and tagged. Sections with no row stay hidden, and while the
//! pointer is over the sidebar nothing moves ([`GroupedView`]).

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
        let order = self.fresh_workspace_order(cx);
        let spaces = self.sidebar_spaces_in(&order, cx);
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
                    GroupedItem::Space(at) => {
                        let Some(mut space) = spaces.get(at).cloned() else {
                            continue;
                        };
                        let Some(&index) = order.get(at) else {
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
}
