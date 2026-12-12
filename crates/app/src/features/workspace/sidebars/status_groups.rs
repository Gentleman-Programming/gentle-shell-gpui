//! The Workspaces list grouped by what its agents do (Group by: Status):
//! up to three sections — Needs you, Working, Idle — this computer's
//! workspaces. Each section carries its count; a header folds its
//! section and the folded state is saved. Rows keep their own
//! components: a workspace its row with its tabs, only placed in its
//! section. Sections with no row stay hidden, and while the pointer is
//! over the sidebar nothing moves: the sections freeze by identity
//! (each keeping the workspaces it froze with, by name), as the drawn
//! order does ([`gentle_core::workspace_groups::FrozenSections`]).

use super::machines::Detached;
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
                // A row carries its workspace's index in the saved list,
                // so a frozen section keeps its workspaces while the
                // fresh order changes behind the pointer.
                let GroupedItem::Space(index) = item else {
                    // The other machines' sessions list in the Machines
                    // section, not here (yet).
                    continue;
                };
                let Some(mut space) = spaces.iter().find(|space| space.index == index).cloned()
                else {
                    continue;
                };
                let named = space.name.to_lowercase().contains(&query);
                space.tabs = self.accordion_tab_count(index, cx);
                let tabs = self.accordion_tabs(index, cx);
                let sessions: Vec<&Detached> = detached
                    .iter()
                    .filter(|d| d.placement == Placement::Workspace(index))
                    .filter(|d| !searching || named || d.at.title.to_lowercase().contains(&query))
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

    /// While the pointer is over the sidebar, a workspace going and
    /// another coming behind the freeze — even at the same count, where
    /// frozen positions would point at different rows — never moves a
    /// survivor's row: each frozen section keeps the workspaces (by
    /// name) it froze with, the gone one drops and the one that came
    /// appends to the section its status puts it in, at that section's
    /// end. Leaving applies the fresh sections.
    #[gpui_kit::test]
    fn a_frozen_section_keeps_its_rows_when_one_workspace_goes_and_another_comes(
        cx: &mut TestAppContext,
    ) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-swap-{}-{:?}",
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
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![
                vec!["needs".to_string()],
                vec!["new".to_string(), "old".to_string()],
            ]
        );
        // Behind the freeze "old" is deleted and "fresh" created: the
        // same count, so frozen positions would point at different rows.
        // The survivors keep their rows — "old" drops, "fresh" (idle,
        // last active just now) appends to the end of the Idle section.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.delete_workspace(1, window, cx);
                        ws.push_space(Some("fresh".into()), root.clone());
                        ws.spaces[2].last_active = 50;
                    });
                })
                .unwrap();
        });
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![
                vec!["needs".to_string()],
                vec!["new".to_string(), "fresh".to_string()],
            ],
            "the survivors keep their rows; the one that came appends to \
             the section its status puts it in"
        );
        // Leaving applies the fresh sections: "fresh", last active most
        // recently, now leads Idle.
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
                vec!["fresh".to_string(), "new".to_string()],
            ],
            "leaving applies the fresh sections"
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
