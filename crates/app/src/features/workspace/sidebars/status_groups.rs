//! The Workspaces list grouped by what its agents do (Group by: Status):
//! up to three sections — Needs you, Working, Idle — this computer's
//! workspaces. Each section carries its count; a header folds its
//! section and the folded state is saved. Rows keep their own
//! components: a workspace its row with its tabs, only placed in its
//! section. Sections with no row stay hidden, and while the pointer is
//! over the sidebar nothing moves: the sections freeze by identity
//! (each keeping the workspaces it froze with, by id), as the drawn
//! order does ([`gentle_core::workspace_groups::FrozenSections`]).
//! While the sections draw they replace the project groups' layout —
//! no project header or fold among them — and the keyboard, the
//! numbered shortcuts and the switcher follow the order the sections
//! draw; Group by: None brings the project groups back, each
//! workspace's membership intact.

use super::machines::Detached;
use super::*;
use crate::features::remote::TerminalInfo;
use crate::features::workspace::workspace_group;
use crate::shared::language;
use gentle_core::remote_machines::Placement;
use gentle_core::workspace_groups::{GroupStatus, GroupedSection};

impl Workspace {
    /// The grouped sections as the sidebar draws them, and how many of
    /// their rows the search leaves. A folded section keeps its header
    /// and count; while searching every section opens — its header
    /// showing the matches it leaves instead of the fold — and only
    /// the rows the search leaves are drawn
    /// ([`Workspace::search_draws_space`]), the same predicate the
    /// keyboard walk and the numbered shortcuts follow
    /// ([`Workspace::grouped_keyboard_spaces`]), so no match can hide
    /// behind a fold and a click never changes the saved one. The
    /// drawn sections are noted as painted here
    /// ([`Workspace::note_group_sections_drawn`]) — every row, the ones
    /// a search hides included, so the note's order survives the
    /// search; the hidden ones' ids are recorded beside it
    /// ([`Workspace::group_search_hidden`]), and the freeze's entry
    /// replaces their status with the live one
    /// ([`Workspace::grouped_painted`]): the sidebar showed them no
    /// status while the search ran.
    pub(super) fn status_groups(
        &mut self,
        detached: &[Detached],
        shells: &[(String, TerminalInfo, Placement)],
        cx: &mut Context<Self>,
    ) -> (Vec<Div>, usize) {
        let searching = self.searching(cx);
        let query = self.sidebar_query(cx);
        // One stamp walk for the whole draw: the drawn order the rows
        // resolve by and the activity keys the sections merge by.
        let products = self.fresh_workspace_products(cx);
        let spaces = self.sidebar_spaces_in(&products.order, detached, cx);
        let sections = self.drawn_group_sections_in(&products, detached, cx);
        // The search's predicate runs once per workspace, not once per
        // row: the same verdict paints the note and decides the row
        // loop, on a render path a background agent redraws often.
        let draws: Vec<bool> = if searching {
            (0..self.spaces.len())
                .map(|index| self.search_draws_space(index, detached, shells, cx))
                .collect()
        } else {
            Vec::new()
        };
        // Every row is noted as painted — a row the search hides keeps
        // the place it last painted in, so the freeze's entry holds a
        // sane order for it instead of appending it at the tail of the
        // rows the search left — while the hidden ones' ids are
        // recorded for the entry to seed by their live status: the
        // sidebar showed them nothing while the search ran, so there
        // is no painted status of theirs to hold.
        self.note_group_sections_drawn(&sections);
        self.group_search_hidden = if searching {
            sections
                .iter()
                .flat_map(|section| section.spaces.iter().copied())
                .filter(|&index| !draws[index])
                .map(|index| self.spaces[index].id)
                .collect()
        } else {
            Vec::new()
        };
        let folded = workspace_group::folded(cx);
        let mut matches = 0;
        let mut drawn: Vec<Div> = Vec::new();
        for section in &sections {
            // A folded section keeps only its header; the search opens
            // every section that has a match.
            if folded.contains(&section.status) && !searching {
                drawn.push(v_flex().gap_px().child(self.section_header(
                    section,
                    true,
                    section.spaces.len(),
                    cx,
                )));
                continue;
            }
            let mut items: Vec<AnyElement> = Vec::new();
            let mut rows = 0;
            for &index in &section.spaces {
                // A row carries its workspace's index in the saved list,
                // so a frozen section keeps its workspaces while the
                // fresh order changes behind the pointer.
                let Some(mut space) = spaces.iter().find(|space| space.index == index).cloned()
                else {
                    continue;
                };
                // The search leaves only matching rows — the same
                // predicate the walk and the numbers follow, read from
                // the once-per-draw verdicts.
                if searching && !draws[index] {
                    continue;
                }
                let named = space.name.to_lowercase().contains(&query);
                space.tabs = self.accordion_tab_count(index, cx);
                let tabs = self.accordion_tabs(index, cx);
                let sessions: Vec<&Detached> = detached
                    .iter()
                    .filter(|d| d.placement == Placement::Workspace(index))
                    .filter(|d| !searching || named || d.at.title.to_lowercase().contains(&query))
                    .collect();
                let shells: Vec<_> = shells
                    .iter()
                    .filter(|(_, _, placement)| *placement == Placement::Workspace(index))
                    .filter(|(_, info, _)| {
                        !searching || named || info.cwd.to_lowercase().contains(&query)
                    })
                    .collect();
                rows += 1;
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
                        self.accordion_guide(index, &tabs, &sessions, &shells, searching, cx)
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
                    .child(self.section_header(
                        section,
                        folded.contains(&section.status) && !searching,
                        rows,
                        cx,
                    ))
                    .children(items),
            );
        }
        (drawn, matches)
    }

    /// Whether a sidebar search leaves workspace `index` a row: its
    /// name matches the query, or one of its tabs does, or a detached
    /// session or shell sitting in it does. The grouped sections draw by this
    /// predicate ([`Workspace::status_groups`]), and the keyboard walk
    /// and the numbered shortcuts follow it
    /// ([`Workspace::grouped_keyboard_spaces`]), so neither can hold a
    /// workspace the sidebar omits.
    pub(in crate::features::workspace) fn search_draws_space(
        &self,
        index: usize,
        detached: &[Detached],
        shells: &[(String, TerminalInfo, Placement)],
        cx: &App,
    ) -> bool {
        let query = self.sidebar_query(cx);
        self.spaces[index].name.to_lowercase().contains(&query)
            || !self.accordion_tabs(index, cx).is_empty()
            || detached.iter().any(|d| {
                d.placement == Placement::Workspace(index)
                    && d.at.title.to_lowercase().contains(&query)
            })
            || shells.iter().any(|(_, info, placement)| {
                *placement == Placement::Workspace(index)
                    && info.cwd.to_lowercase().contains(&query)
            })
    }

    /// A section header's click: fold or unfold its section, saved in
    /// the app's settings — unless a search is on: every section opens
    /// for a search and the header shows the matches it leaves, so a
    /// fold toggled behind one would apply invisibly when the search
    /// closes; the click leaves the saved fold alone then. The fold
    /// ends a Next / Previous run
    /// ([`Workspace::workspace_cycle`]): a run walks one order, the one
    /// drawn when it began, and the fold changes what is drawn — a
    /// step would otherwise open a row the fold took off the screen.
    pub(super) fn toggle_section_fold(&mut self, status: GroupStatus, cx: &mut Context<Self>) {
        if self.searching(cx) {
            return;
        }
        self.workspace_cycle = None;
        workspace_group::toggle_folded(status, cx);
        cx.notify();
    }

    /// A section's header, like the sidebar's other section headers: its
    /// chevron, its name and its count — while a search is on, the
    /// matches it leaves in the section, and no fold to click: every
    /// section opens for the search, so its header cannot fold one.
    /// A click folds or unfolds the section, saved in the app's
    /// settings.
    fn section_header(
        &self,
        section: &GroupedSection,
        folded: bool,
        count: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let status = section.status;
        let count: SharedString = count.to_string().into();
        let searching = self.searching(cx);
        let tip: SharedString = language::text(cx, "workspace.sidebar.group.fold_tip").into();
        let fold = (!searching).then(|| {
            cx.listener(move |this: &mut Workspace, _, _, cx| {
                this.toggle_section_fold(status, cx);
            })
        });
        let mut header = h_flex()
            .id(SharedString::from(format!("status-group-{}", status.id())))
            .flex_none()
            .w_full()
            .px_2()
            .pt_3()
            .pb_1()
            .gap_1()
            .rounded_md()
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
            );
        if let Some(fold) = fold {
            header = header
                .cursor_pointer()
                .hover(|d| d.bg(ui::surface_hover()))
                .when(!self.popups_open(), |d| {
                    d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .on_click(fold);
        }
        header
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Space;
    use super::super::super::Tab;
    use super::super::super::Workspace;
    use super::super::super::tab_panel::tests::with_workspace;
    use super::GroupStatus;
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
    ) -> Vec<(GroupStatus, Vec<usize>)> {
        cx.read(|cx| {
            let ws = workspace.read(cx);
            let products = ws.fresh_workspace_products(cx);
            ws.drawn_group_sections(&products, cx)
                .into_iter()
                .map(|section| (section.status, section.spaces))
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
                        ws.push_space(Some("fresh".into()), root.clone(), cx);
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
            let products = ws.fresh_workspace_products(cx);
            let entries = ws.sidebar_spaces(cx);
            ws.drawn_group_sections(&products, cx)
                .iter()
                .map(|section| {
                    section
                        .spaces
                        .iter()
                        .filter_map(|index| {
                            entries
                                .iter()
                                .find(|space| space.index == *index)
                                .map(|space| space.name.to_string())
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
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
                (GroupStatus::Idle, vec![2, 3]),
            ]
        );
        // Last activity orders the section's rows by the same stamp: the
        // workspace last opened first. A row carries its workspace's
        // saved index, whatever its drawn position.
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
                (GroupStatus::Idle, vec![3, 2]),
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
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
                (GroupStatus::Idle, vec![3, 2]),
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
                (GroupStatus::NeedsYou, vec![1, 0]),
                (GroupStatus::Idle, vec![3, 2]),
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
                (GroupStatus::NeedsYou, vec![0, 1]),
                (GroupStatus::Idle, vec![2, 3]),
            ]
        );
    }

    /// Renaming a workspace while grouped keeps its row in its section
    /// and in its place in it, frozen or not: the grouped freeze keys
    /// rows by their workspace ids, which a rename never changes, so
    /// the renamed row keeps its place instead of dropping to the end
    /// of its section.
    #[gpui_kit::test]
    fn a_renamed_workspace_keeps_its_row_in_its_section(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-rename-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // Two idle workspaces; Last activity draws "alpha" (30) before
        // "beta" (10).
        let spaces = vec![
            Space::new("alpha".into(), root.clone()),
            Space::new("beta".into(), root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, _| {
                        ws.spaces[0].last_active = 30;
                        ws.spaces[1].last_active = 10;
                    });
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // The pointer over the sidebar freezes what is drawn: Idle
        // holds "alpha" then "beta".
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx))
                })
                .unwrap();
        });
        // Renaming "alpha", drawn first, keeps its row first in Idle.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.rename_workspace(0, "renamed".into(), cx))
                })
                .unwrap();
        });
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![vec!["renamed".to_string(), "beta".to_string()]],
            "the renamed workspace keeps its row, not the section's end"
        );
        // Leaving applies the fresh sections: the same rows, new name.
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
            vec![vec!["renamed".to_string(), "beta".to_string()]]
        );
    }

    /// Two workspaces can share a name — nothing dedupes a
    /// hand-edited `workspaces.json` — so the grouped freeze keys each
    /// row by its workspace's id, like the flat order's freeze: under
    /// a held freeze each of two same-named workspaces keeps its own
    /// section and its own place in it, through a rename of one of
    /// them and a status change behind the freeze, and leaving applies
    /// the fresh sections.
    #[gpui_kit::test]
    fn two_workspaces_named_alike_each_keep_their_own_frozen_section(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-alike-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // Two workspaces named "api": the first waits, the second runs.
        let spaces = vec![
            Space::new("api".into(), root.clone()),
            Space::new("api".into(), root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        // A waiting pane in the first "api", a running one in the
        // second.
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
                            pane.needs_you = at == 0;
                            pane.running = at == 1;
                        }
                    });
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        // Before the freeze the sections hold one row each, by index.
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
            ]
        );
        // The pointer over the sidebar freezes what is drawn: each of
        // the two "api" rows keeps its own section.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx))
                })
                .unwrap();
        });
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
            ],
            "each of the two same-named rows keeps its own frozen section"
        );
        // Renaming one of them keeps both rows where they froze.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.rename_workspace(1, "renamed".into(), cx))
                })
                .unwrap();
        });
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
            ],
            "a rename of one of them keeps both rows in their places"
        );
        // Both agents go quiet behind the freeze: each row keeps the
        // section it froze in.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, _| {
                        for at in 0..2 {
                            let panes: Vec<_> =
                                ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                            let pane = ws.panes.get_mut(&panes[0]).unwrap();
                            pane.needs_you = false;
                            pane.running = false;
                        }
                    });
                })
                .unwrap();
        });
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
            ],
            "a status change behind the freeze moves neither row"
        );
        // Leaving applies the fresh sections: both quiet now, both
        // idle together.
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
            vec![(GroupStatus::Idle, vec![0, 1])],
            "leaving applies the fresh sections"
        );
    }

    /// Under Group by: Status with Manual order the sections still
    /// freeze while the pointer is over the sidebar — an agent's state
    /// moves a row between sections on its own even when no order
    /// sorts the rows inside them — while the flat list Manual draws
    /// never freezes: nothing moves a row there on its own.
    #[gpui_kit::test]
    fn the_sections_freeze_under_manual_while_grouped(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-manual-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "calm" idle, "busy" working, in their saved order.
        let spaces = vec![
            Space::new("calm".into(), root.clone()),
            Space::new("busy".into(), root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 1, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        // A running pane in "busy"; "calm" has none.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                        let panes: Vec<_> =
                            ws.spaces[1].tabs.iter().flat_map(Tab::leaves).collect();
                        let pane = ws.panes.get_mut(&panes[0]).unwrap();
                        pane.running = true;
                    });
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![vec!["busy".to_string()], vec!["calm".to_string()],]
        );
        // The pointer over the sidebar freezes the sections, Manual or
        // not: "busy" stops working behind the freeze and stays in
        // Working until the pointer leaves.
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
                    });
                })
                .unwrap();
        });
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![vec!["busy".to_string()], vec!["calm".to_string()],],
            "the sections freeze under Manual while the pointer is over"
        );
        // The flat order Manual draws never freezes: its drawn order is
        // always the saved one.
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
            vec![vec!["calm".to_string(), "busy".to_string()]],
            "leaving applies the fresh sections"
        );
        cx.read(|cx| {
            assert_eq!(
                workspace.read(cx).drawn_workspace_order(cx),
                vec![0, 1],
                "the flat order never freezes under Manual"
            )
        });
    }

    /// While a search lists every section open, a section header's click
    /// leaves the saved fold alone: the fold applies to the closed list,
    /// so toggling it behind a search would move rows invisibly when the
    /// search closes. Without a search the click folds and unfolds as
    /// always (isolated: the save writes the data dir).
    #[gpui_kit::test]
    fn a_search_leaves_the_saved_folds_alone(cx: &mut TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "features::workspace::sidebars::status_groups::tests::a_search_leaves_the_saved_folds_alone",
        ) {
            return;
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-fold-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        let spaces = vec![Space::new("calm".into(), root.clone())];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        // While a search is on, the header's click does not fold.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.tab_search
                            .update(cx, |input, cx| input.set_value("calm", window, cx));
                        ws.toggle_section_fold(GroupStatus::Idle, cx);
                    });
                })
                .unwrap();
        });
        cx.read(|cx| {
            assert!(
                workspace_group::folded(cx).is_empty(),
                "a fold toggled behind a search does not persist"
            )
        });
        // Without a search the click folds, and unfolds again.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.tab_search
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        ws.toggle_section_fold(GroupStatus::Idle, cx);
                    });
                })
                .unwrap();
        });
        cx.read(|cx| {
            assert_eq!(
                workspace_group::folded(cx),
                vec![GroupStatus::Idle],
                "without a search the fold saves as always"
            )
        });
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.toggle_section_fold(GroupStatus::Idle, cx))
                })
                .unwrap();
        });
        cx.read(|cx| assert!(workspace_group::folded(cx).is_empty(), "and unfolds again"));
    }

    /// A deleted workspace's id leaves the frozen sections with its
    /// row: a workspace that later reuses the name is a new id that
    /// appends to the end of the section its status puts it in instead
    /// of taking the gone row's frozen place, and no row draws twice —
    /// the grouped side of what the flat order's freeze does on delete
    /// ([`gentle_core::workspace_groups::FrozenSections::removed`]).
    #[gpui_kit::test]
    fn a_deleted_workspace_leaves_its_frozen_section_place(cx: &mut TestAppContext) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-deleted-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "needs" (30) waits, "gone" (20) and "stays" (10) are idle:
        // Last activity draws Idle as gone, stays — the deleted row's
        // frozen place is not its section's last.
        let spaces = vec![
            Space::new("needs".into(), root.clone()),
            Space::new("gone".into(), root.clone()),
            Space::new("stays".into(), root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                        let panes: Vec<_> =
                            ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                        ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
                        ws.spaces[0].last_active = 30;
                        ws.spaces[1].last_active = 20;
                        ws.spaces[2].last_active = 10;
                    });
                })
                .unwrap();
        });
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        cx.update(|cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity)));
        // The pointer over the sidebar freezes what is drawn: Idle holds
        // "gone" then "stays".
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, _, cx| {
                    workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx))
                })
                .unwrap();
        });
        // "gone" is deleted and another "gone" created: it appends to
        // the end of Idle, after "stays" — not to the deleted row's
        // frozen place before it.
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.delete_workspace(1, window, cx);
                        ws.push_space(Some("gone".into()), root.clone(), cx);
                    });
                })
                .unwrap();
        });
        assert_eq!(
            drawn_names(&workspace, cx),
            vec![
                vec!["needs".to_string()],
                vec!["stays".to_string(), "gone".to_string()],
            ],
            "the new \"gone\" appends after \"stays\", once"
        );
    }

    /// Entering the sidebar freezes the sections on screen, not the
    /// freshly computed ones: a status change between the last paint and
    /// the pointer's entry has already moved the fresh sections, but no
    /// frame has painted them — the entry must not move a row under the
    /// pointer. The fresh sections apply when the pointer leaves.
    #[gpui_kit::test]
    fn entering_freezes_the_sections_the_last_frame_painted(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::render::tests::drawn_workspaces;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-enter-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        let spaces = vec![
            Space::new("runs".into(), root.clone()),
            Space::new("calm".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        // A running pane in "runs"; "calm" has none, so the sections
        // paint Working ["runs"], Idle ["calm"].
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = true;
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        draw(&mut cx);
        // The pane stops running behind a repaint that has not happened:
        // the fresh sections draw both idle, but the screen still shows
        // Working ["runs"], Idle ["calm"]. The pointer enters before the
        // repaint — the race the freeze guards.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = false;
                cx.notify();
                ws.workspace_order_hover(true, cx);
            })
        });
        assert_eq!(
            drawn(&workspace, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1]),
            ],
            "the entry freezes the sections on screen, not the fresh ones"
        );
        // The repaint the change asked for draws the frozen sections too.
        draw(&mut cx);
        assert_eq!(
            drawn(&workspace, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1]),
            ]
        );
        // The pointer leaves: the fresh sections apply at last.
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.workspace_order_hover(false, cx)));
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Idle, vec![0, 1])],
            "leaving applies the fresh sections"
        );
    }

    /// An order change never seeds the grouped freeze from the previous
    /// setting's paint: the note the entry seeds from is the old
    /// setting's, none of which the new setting draws, so the change
    /// drops it and an entry before the change's repaint seeds from the
    /// fresh sections — the ones the new setting gives — instead of
    /// resurrecting the previous setting's sections under it. The
    /// grouped side of what the machines' note does on the same change
    /// ([`Workspace::workspace_order_changed`]).
    #[gpui_kit::test]
    fn an_order_change_never_seeds_the_sections_from_the_previous_settings_paint(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::render::tests::drawn_workspaces;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-change-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "a" was last active at 10, "b" at 90: Last activity draws b
        // first, Manual the saved order.
        let space = |name: &str, last_active: u64| {
            let mut space = Space::new(name.into(), root.clone());
            space.last_active = last_active;
            space
        };
        let spaces = vec![space("a", 10), space("b", 90)];
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_order::Choice(WorkspaceOrder::Activity));
        });
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx))
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The sidebar paints the sections under Last activity: both
        // idle, b first.
        draw(&mut cx);
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Idle, vec![1, 0])]
        );
        // Manual, the pointer outside: the saved order is what would
        // draw, and the change repaints — but the change and the entry
        // land within one update, before that repaint.
        cx.update(|_, cx| cx.set_global(workspace_order::Choice(WorkspaceOrder::Manual)));
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.workspace_order_changed(cx);
                ws.workspace_order_hover(true, cx);
            })
        });
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Idle, vec![0, 1])],
            "the entry before the repaint seeds from the fresh sections of the new setting"
        );
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.workspace_order_hover(false, cx)));
    }

    /// The vertical tab panel's removal — here by switching to
    /// horizontal tabs; hiding the navigator does the same — releases
    /// the grouped sections' freeze with the flat order's: no hover or
    /// mouse-up can ever arrive from an undrawn panel to end it, so a
    /// status change that happened behind the freeze applies as soon
    /// as the panel is gone.
    #[gpui_kit::test]
    fn switching_to_horizontal_tabs_releases_the_grouped_freeze(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::render::tests::drawn_workspaces;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-gone-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        let spaces = vec![
            Space::new("runs".into(), root.clone()),
            Space::new("calm".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        // A running pane in "runs"; "calm" has none, so the sections
        // paint Working ["runs"], Idle ["calm"].
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
                let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = true;
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        draw(&mut cx);
        // The pointer over the panel freezes the drawn sections.
        cx.update(|_, cx| workspace.update(cx, |ws, cx| ws.workspace_order_hover(true, cx)));
        // The pane stops running behind the freeze.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, _| {
                let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = false;
            })
        });
        assert_eq!(
            drawn(&workspace, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1]),
            ],
            "the freeze holds the rows while the pointer is over the panel"
        );
        // Horizontal tabs: the panel stops being drawn, and the next
        // draw releases the grouped freeze with the flat one.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx))
        });
        draw(&mut cx);
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Idle, vec![0, 1])],
            "the sections draw fresh once the panel is gone"
        );
    }

    /// Turning Group by off releases the sections' freeze: the pointer
    /// leaves the sidebar while no section draws, so with Group by: Status
    /// back on the rows follow their agents again.
    #[gpui_kit::test]
    fn turning_group_by_off_releases_the_grouped_freeze(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::render::tests::drawn_workspaces;
        let spaces = ["runs", "calm"]
            .map(|name| Space::new(name.into(), std::env::temp_dir()))
            .into();
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (workspace, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        let set_running = |cx: &mut gpui_kit::VisualTestContext, running: bool| {
            workspace.update(cx, |ws, _| {
                let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = running;
            })
        };
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(
                    PaneKind::Terminal,
                    std::env::temp_dir(),
                    None,
                    None,
                    window,
                    cx,
                );
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        set_running(&mut cx, true);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        let hover = |cx: &mut gpui_kit::VisualTestContext, over: bool| {
            workspace.update(cx, |ws, cx| ws.workspace_order_hover(over, cx))
        };
        let group_by = |cx: &mut gpui_kit::VisualTestContext, choice: WorkspaceGroupBy| {
            cx.update(|_, cx| {
                cx.set_global(workspace_group::Choice(choice));
                workspace.update(cx, |ws, cx| ws.workspace_order_changed(cx));
            })
        };
        // Still frozen while Status stays on: a change of the setting
        // under the pointer keeps holding the rows.
        hover(&mut cx, true);
        group_by(&mut cx, WorkspaceGroupBy::Status);
        set_running(&mut cx, false);
        assert_eq!(
            drawn(&workspace, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1])
            ],
            "the pointer over the sidebar holds the rows"
        );
        set_running(&mut cx, true);
        // Off with the pointer over the sidebar, which leaves before
        // Status comes back.
        group_by(&mut cx, WorkspaceGroupBy::None);
        hover(&mut cx, false);
        group_by(&mut cx, WorkspaceGroupBy::Status);
        set_running(&mut cx, false);
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Idle, vec![0, 1])],
            "nothing holds the rows once the pointer left"
        );
    }

    /// Folding a section mid-run ends the Next / Previous run: the run
    /// walks one order, the one drawn when it began, and the fold
    /// changes what is drawn — a step would otherwise open a row the
    /// fold took off the screen. Unfolding ends the run too, and the
    /// next one walks the rows the fold had hidden, back on screen
    /// (isolated: the fold toggle saves the data dir).
    #[gpui_kit::test]
    fn folding_a_section_mid_run_ends_the_keyboard_run(cx: &mut TestAppContext) {
        use super::super::super::NextWorkspace;
        use crate::features::workspaces::TabLayout;
        if crate::features::workspace::isolate_test_homes(
            "features::workspace::sidebars::status_groups::tests::folding_a_section_mid_run_ends_the_keyboard_run",
        ) {
            return;
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-run-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "needs" waits, "one" and "two" rest: the sections draw
        // Needs you [needs], Idle [one, two].
        let spaces = vec![
            Space::new("needs".into(), root.clone()),
            Space::new("one".into(), root.clone()),
            Space::new("two".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            // The grouped walk belongs to the expanded sidebar, so the
            // fixture draws vertical tabs.
            ws.set_tab_layout(TabLayout::Vertical, cx);
            ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
            let panes: Vec<_> = ws.spaces[0].tabs.iter().flat_map(Tab::leaves).collect();
            ws.panes.get_mut(&panes[0]).unwrap().needs_you = true;
            // The run begins: Next walks the drawn sections — needs,
            // one, two — and reaches "one".
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 1);
            // Idle folds mid-run: the run ends, so the next step walks
            // what is drawn now and never opens "two", which the fold
            // hid — it wraps to "needs" instead.
            ws.toggle_section_fold(GroupStatus::Idle, cx);
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(
                ws.current, 0,
                "the fold ends the run: the step never opens the folded row"
            );
            // Unfolding ends the run again, and the next one walks
            // "one" and "two" back on screen.
            ws.toggle_section_fold(GroupStatus::Idle, cx);
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 1);
            ws.on_next_workspace(&NextWorkspace, window, cx);
            assert_eq!(ws.current, 2, "the unfolded rows are back in the walk");
        });
    }

    /// A search starting or clearing mid-run ends the Next / Previous
    /// run, as a fold does: a search opens every section — the run
    /// captures rows a fold had taken off the walk — and clearing it
    /// folds them again, so a captured run would step into a row no
    /// longer on screen. The run ends at the step, from the live
    /// query, whether or not the frame that paints the change has
    /// arrived — the step after the paint walks the same rows either
    /// way.
    #[gpui_kit::test]
    fn a_search_clearing_mid_run_ends_the_keyboard_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::NextWorkspace;
        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-search-run-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "needs" waits, "works" runs and "idle" rests: with Idle
        // folded, the sections walk needs then works, while a search
        // opens Idle too. Every name carries "bench", so the search
        // below matches all three: the walk holds the folded "idle"
        // too, and a run that captured it — reused stale once the
        // search clears — would step into it, which a fresh walk
        // never does.
        let spaces = vec![
            Space::new("needs bench".into(), root.clone()),
            Space::new("works bench".into(), root.clone()),
            Space::new("idle bench".into(), root.clone()),
        ];
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // A search starts — every section opens, the folded Idle
        // included: the walk holds all three rows.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("bench", window, cx));
            })
        });
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(
                    ws.grouped_keyboard_spaces(window, cx),
                    Some(vec![0, 1, 2]),
                    "the search opens every section: the walk holds the folded row"
                );
            })
        });
        // Next: the run captures all the rows, Idle's included, and
        // reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The search clears: Idle folds again, and the run ends with
        // it — the next step walks the sections on screen and wraps to
        // "needs", never opening the folded "idle" the captured run
        // would step into.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
            })
        });
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 0,
                "the cleared search ends the run: the step never opens the folded row"
            )
        });
    }

    /// A search that leaves a workspace no row — its name, its tabs
    /// and its detached sessions none of them matching — takes it off
    /// the keyboard walk too: the walk and the numbered shortcuts hold
    /// only the rows the grouped sidebar draws, so Next from a matched
    /// workspace never selects a hidden one, and the number for the
    /// hidden one's position targets nothing. A query typed mid-run
    /// ends the run, as any query change does: the step walks the rows
    /// the live query leaves, not the ones the run captured before it.
    #[gpui_kit::test]
    fn a_search_hiding_a_workspace_hides_it_from_the_walk_and_the_numbers(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::NextWorkspace;
        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-hidden-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "aa" and "ab" match "a"; "zz" matches nothing: the sections
        // draw only the first two rows.
        let spaces = vec![
            Space::new("aa".into(), root.clone()),
            Space::new("ab".into(), root.clone()),
            Space::new("zz".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 1, 1000., 1.);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                // The grouped walk belongs to the expanded sidebar, so
                // the fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("a", window, cx));
                // From "ab" Next wraps to "aa", never the hidden "zz".
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 0, "the hidden workspace is never selected");
                // And back: the walk holds the two drawn rows.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 1, "the walk wraps over the drawn rows");
                // Workspace 3 would be "zz"'s place in the full list:
                // the search leaves no third row to target.
                ws.go_to_workspace(3, window, cx);
                assert_eq!(ws.current, 1, "no number targets the hidden workspace");
            })
        });
        // A query typed mid-run ends the run: without one the run walks
        // every row — to "zz", on screen again — and the typed query
        // ends it, so the next step walks the rows the query leaves
        // instead of stepping into the hidden one the run captured.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 2, "without a search the run walks every row");
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("a", window, cx));
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 0,
                    "the typed query ends the run: the hidden row is never opened"
                );
            })
        });
    }

    /// A rename ends a Next / Previous run, as a query change does: a
    /// rename can take a workspace out of the search's matches, so a
    /// captured run would step into a row the sidebar no longer draws.
    /// The CLI's and the sidebar's renames both go through it, so the
    /// run ends wherever the name changed.
    #[gpui_kit::test]
    fn a_rename_hiding_a_workspace_from_the_search_ends_the_run(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::NextWorkspace;
        use super::super::super::render::tests::drawn_workspaces;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-rename-run-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "match-a", "match-b" and "match-c" match "match": the
        // sections draw all three rows while the search runs.
        let spaces = vec![
            Space::new("match-a".into(), root.clone()),
            Space::new("match-b".into(), root.clone()),
            Space::new("match-c".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                // The grouped walk belongs to the expanded sidebar, so
                // the fixture draws vertical tabs.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("match", window, cx));
                // Next starts a run: it goes to "match-b", capturing
                // the rows the query matched.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 1);
                // "match-c" is renamed out of the query's matches: the
                // run ends with the rename, so the next step wraps
                // over the rows the query leaves, never the hidden one
                // the captured run would step into.
                ws.rename_workspace(2, "gamma".into(), cx);
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(
                    ws.current, 0,
                    "the rename ends the run: the hidden row is never opened"
                );
                // The walk keeps to the drawn rows.
                ws.on_next_workspace(&NextWorkspace, window, cx);
                assert_eq!(ws.current, 1, "the walk wraps over the drawn rows");
            })
        });
    }

    /// A query change ends a Next / Previous run at the step, from the
    /// live query — not at the paint of the change: a step can arrive
    /// before the frame that paints it (two queued key events, one
    /// slow frame), and the captured run would step into a row the
    /// new query took off the screen. Here the search lifts mid-run
    /// with no paint between, so the fold it restores hides "idle"
    /// again: the step wraps to "needs", never opening the folded row.
    #[gpui_kit::test]
    fn a_query_change_mid_run_ends_the_run_before_its_paint(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::NextWorkspace;
        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-live-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "needs" waits, "works" runs and "idle" rests: with Idle
        // folded, the sections walk needs then works, while a search
        // opens Idle too. Every name carries "bench", so the search
        // below matches all three: the walk holds the folded "idle"
        // too, and a run that captured it — reused stale once the
        // search clears — would step into it, which a fresh walk
        // never does.
        let spaces = vec![
            Space::new("needs bench".into(), root.clone()),
            Space::new("works bench".into(), root.clone()),
            Space::new("idle bench".into(), root.clone()),
        ];
        cx.update(|cx| {
            cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status));
            cx.set_global(workspace_group::Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for (at, needs_you, running) in [(0, true, false), (1, false, true)] {
                    ws.switch_workspace(at, window, cx);
                    ws.open_tab(
                        PaneKind::Terminal,
                        std::env::temp_dir(),
                        None,
                        None,
                        window,
                        cx,
                    );
                    let panes: Vec<_> = ws.spaces[at].tabs.iter().flat_map(Tab::leaves).collect();
                    let pane = ws.panes.get_mut(&panes[0]).unwrap();
                    pane.needs_you = needs_you;
                    pane.running = running;
                }
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // A search starts — every section opens, the folded Idle
        // included: the walk holds all three rows.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("bench", window, cx));
            })
        });
        draw(&mut cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(
                    ws.grouped_keyboard_spaces(window, cx),
                    Some(vec![0, 1, 2]),
                    "the search opens every section: the walk holds the folded row"
                );
            })
        });
        // Next: the run captures all the rows, Idle's included, and
        // reaches "works".
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| assert_eq!(ws.current, 1));
        // The search clears and the next step arrives before the frame
        // that paints the change: no paint ends the run in between, so
        // only the live query can — the step walks the sections on
        // screen and wraps to "needs", never opening the folded
        // "idle" the captured run would step into.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
                ws.on_next_workspace(&NextWorkspace, window, cx);
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 0,
                "the query change ends the run before its paint: the step \
                 never opens the folded row"
            )
        });
    }

    /// While a search runs, the rows it hides are not on screen, so the
    /// freeze's entry seeds them by their live status — never at one
    /// the sidebar did not show — while keeping the place they last
    /// painted in: a hidden workspace whose status changes behind the
    /// search freezes in its live section, at its painted place in the
    /// order.
    #[gpui_kit::test]
    fn a_search_hidden_workspace_freezes_by_its_live_status(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-hidden-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // "alpha" rests; "beta" works. The search leaves "alpha" a
        // row and hides "beta": neither its name nor its tab matches.
        let spaces = vec![
            Space::new("alpha".into(), root.clone()),
            Space::new("beta".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.switch_workspace(1, window, cx);
                ws.open_tab(
                    PaneKind::Terminal,
                    std::env::temp_dir(),
                    None,
                    None,
                    window,
                    cx,
                );
                let panes: Vec<_> = ws.spaces[1].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = true;
                ws.switch_workspace(0, window, cx);
                ws.set_tab_layout(TabLayout::Vertical, cx);
            })
        });
        draw(&mut cx);
        // The search leaves "alpha" alone on screen, and the paint
        // notes every row: "beta" at the head of the order it painted
        // in — its Working section draws above "alpha"'s Idle — with
        // its id recorded as one the search hid.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("alpha", window, cx));
            })
        });
        draw(&mut cx);
        // Behind the search, "beta" goes idle — and the pointer enters
        // before any frame paints the change.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let panes: Vec<_> = ws.spaces[1].tabs.iter().flat_map(Tab::leaves).collect();
                ws.panes.get_mut(&panes[0]).unwrap().running = false;
                ws.workspace_order_hover(true, cx);
            })
        });
        assert_eq!(
            drawn(&ws, &cx),
            vec![(GroupStatus::Idle, vec![1, 0])],
            "the hidden workspace freezes by its live status, never at one the sidebar did not show"
        );
    }

    /// A search hides rows, but their order is not lost with them: the
    /// paint notes every row — the hidden ones at the place they last
    /// painted in — so a pointer entering during the search freezes
    /// them there, not at the tail of the rows the search left. A
    /// query cleared under the pointer draws the saved order again,
    /// never the visible row first with the hidden ones appended
    /// behind it.
    #[gpui_kit::test]
    fn a_search_hidden_row_keeps_its_painted_place_in_the_frozen_order(cx: &mut TestAppContext) {
        use crate::features::workspaces::TabLayout;

        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspace::workspace_group;
        use gentle_core::workspace_groups::WorkspaceGroupBy;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-hidden-order-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let root = scratch.0.clone();
        // All three idle under Manual order: one Idle section in the
        // saved order. The search leaves "gamma" alone on screen — a
        // row that is not first in the saved list.
        let spaces = vec![
            Space::new("alpha".into(), root.clone()),
            Space::new("beta".into(), root.clone()),
            Space::new("gamma".into(), root.clone()),
        ];
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // The search leaves "gamma" alone on screen, with the pointer
        // outside the sidebar.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("gamma", window, cx));
            })
        });
        draw(&mut cx);
        // The pointer enters, and the query clears with it still over
        // the sidebar — the way clearing the search field's own text
        // does.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| ws.workspace_order_hover(true, cx));
        });
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
            })
        });
        draw(&mut cx);
        assert_eq!(
            drawn(&ws, &cx),
            vec![(GroupStatus::Idle, vec![0, 1, 2])],
            "the hidden rows keep the place they last painted in, not the \
             tail of the row the search left"
        );
    }

    /// This machine's server, connected over a socket whose other end
    /// the caller keeps alive for the test's life, as the binding the
    /// returned stream goes into: nothing is sent on it, but dropping
    /// it would read as the server going away. The sessions it
    /// lists are what the app's status lookups read. (Like the remote
    /// test helpers, this is `unix` only.)
    #[cfg(all(test, unix))]
    fn serve_here(
        cx: &mut TestAppContext,
        dir: &std::path::Path,
        sessions: Vec<pi_rpc::remote::relay::SessionInfo>,
    ) -> std::os::unix::net::UnixStream {
        use pi_rpc::remote::{Connection, Stream};

        use crate::features::remote;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        cx.update(|cx| {
            remote::load(
                Some(dir.join("settings.json")),
                Some(dir.join("remote")),
                false,
                cx,
            );
            remote::serve_this_machine(
                Connection::plain(Stream::Unix(ours), "here".into()).unwrap(),
                sessions,
                cx,
            );
        });
        theirs
    }

    /// A session left running in the background — its tab closed, its
    /// detached row still listing under the workspace — is still the
    /// workspace's agent: what it does counts in the workspace's
    /// status, and an asleep one stays idle.
    #[cfg(all(test, unix))]
    #[gpui_kit::test]
    fn a_detached_session_counts_in_its_workspaces_status(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-detached-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let app_root = scratch.0.join("app");
        let calm_root = scratch.0.join("calm");
        std::fs::create_dir_all(&app_root).unwrap();
        std::fs::create_dir_all(&calm_root).unwrap();
        let spaces = vec![
            Space::new("app".into(), app_root.clone()),
            Space::new("calm".into(), calm_root.clone()),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        // This machine's server lists a waiting session in "app" and an
        // asleep one in "calm", neither held by a tab.
        let session = |id: &str, cwd: &std::path::Path| SessionInfo {
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..SessionInfo::named(id, id)
        };
        let mut waiter = session("waiter", &app_root);
        waiter.activity = Some(Wire::Waiting);
        let mut sleeper = session("sleeper", &calm_root);
        sleeper.hibernated = true;
        let _server_end = serve_here(cx, &scratch.0, vec![waiter, sleeper]);
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Idle, vec![1]),
            ],
            "the waiting detached session needs you; the asleep one stays idle"
        );
    }

    /// A restored tab the server reports failed needs you before it is
    /// even built: the saved served id its pane carries still counts,
    /// as it does for the sessions a tab holds
    /// ([`Workspace::served_here`]).
    #[cfg(all(test, unix))]
    #[gpui_kit::test]
    fn a_failing_restored_tab_needs_you_before_it_is_built(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        use crate::features::workspaces::{SavedPane, SavedTab};
        use crate::shared::pane::PaneTree;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-unbuilt-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        // One workspace with a single tab not built yet, following the
        // session "s1" the server lists as failed.
        let mut space = Space::new("app".into(), root.clone());
        space.tabs.push(Tab {
            id: 1,
            pinned: false,
            state: super::super::super::TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    agent: None,
                    kind: PaneKind::Agent,
                    cwd: root.clone(),
                    path: None,
                    session: None,
                    title: Some("s1".into()),
                    served: Some("s1".into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        });
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, vec![space], 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        let mut failed = SessionInfo::named("s1", "s1");
        failed.cwd = Some(root.to_string_lossy().into_owned());
        failed.activity = Some(Wire::Error);
        failed.error = Some("the agent ended".into());
        let _server_end = serve_here(cx, &scratch.0, vec![failed]);
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        assert_eq!(
            drawn(&workspace, cx),
            vec![(GroupStatus::NeedsYou, vec![0])],
            "the failing session its unbuilt tab follows needs you"
        );
    }

    /// A restored tab the server reports waiting or working counts
    /// before it is built too, classified as the detached sessions
    /// are: waiting needs you, working works, and an asleep one keeps
    /// the workspace idle.
    #[cfg(all(test, unix))]
    #[gpui_kit::test]
    fn a_restored_tab_counts_its_sessions_state_before_it_is_built(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        use crate::features::workspaces::{SavedPane, SavedTab};
        use crate::shared::pane::PaneTree;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-unbuilt-waiting-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        // Three workspaces, each with a single tab not built yet,
        // following a session the server lists: "waiter" waiting,
        // "runner" working, "sleeper" asleep.
        let tab = |id: usize, session: &str| Tab {
            id,
            pinned: false,
            state: super::super::super::TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    agent: None,
                    kind: PaneKind::Agent,
                    cwd: scratch.0.clone(),
                    path: None,
                    session: None,
                    title: Some(session.into()),
                    served: Some(session.into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        };
        let space = |name: &str, id: usize, session: &str| {
            let mut space = Space::new(name.into(), scratch.0.join(name));
            space.tabs.push(tab(id, session));
            space
        };
        std::fs::create_dir_all(&scratch.0).unwrap();
        let spaces = vec![
            space("waiter", 1, "waiter"),
            space("runner", 2, "runner"),
            space("sleeper", 3, "sleeper"),
        ];
        type Captured = gpui::Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, spaces, 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        let session = |id: &str| SessionInfo {
            cwd: Some(scratch.0.join(id).to_string_lossy().into_owned()),
            ..SessionInfo::named(id, id)
        };
        let mut waiter = session("waiter");
        waiter.activity = Some(Wire::Waiting);
        let mut runner = session("runner");
        runner.activity = Some(Wire::Working);
        let mut sleeper = session("sleeper");
        sleeper.hibernated = true;
        let _server_end = serve_here(cx, &scratch.0, vec![waiter, runner, sleeper]);
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        assert_eq!(
            drawn(&workspace, cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Working, vec![1]),
                (GroupStatus::Idle, vec![2]),
            ],
            "a waiting restored tab needs you, a working one works, \
             an asleep one stays idle"
        );
    }

    /// A visit never moves the visited row's own section in the update
    /// it switches: its restored tab builds in the switch, and the
    /// server's tone keeps classifying the session the tab follows —
    /// the pane the build carries holds idle flags, and the tone
    /// covers a served pane for its whole life — so the
    /// workspace stays in Working. The run stores the sections as it
    /// began with them, so a change the step made itself is never
    /// read as an outside one on the next step: rapid Next presses
    /// before any snapshot lands keep walking the order the run
    /// captured, instead of rebuilding the walk and bouncing back to
    /// the workspace just left. (The socket carries no traffic, so no
    /// snapshot ever lands here.)
    #[cfg(all(test, unix))]
    #[gpui_kit::test]
    fn a_visit_building_a_restored_tab_keeps_the_walk(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        use super::super::super::NextWorkspace;
        use super::super::super::render::tests::drawn_workspaces;
        use crate::features::workspaces::{SavedPane, SavedTab, TabLayout};
        use crate::shared::pane::PaneTree;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-steps-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        // The saved order is B, C, A, and B and C each hold one
        // restored tab following a session this machine's server
        // reports working; the current workspace A is idle. The
        // grouped walk is B, C, A — Working above Idle.
        let tab = |id: usize, session: &str, root: std::path::PathBuf| Tab {
            id,
            pinned: false,
            state: super::super::super::TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    agent: None,
                    kind: PaneKind::Agent,
                    cwd: root,
                    path: None,
                    session: None,
                    title: Some(session.into()),
                    served: Some(session.into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        };
        let space = |name: &str, tab: Option<Tab>| {
            std::fs::create_dir_all(scratch.0.join(name)).unwrap();
            let mut space = Space::new(name.into(), scratch.0.join(name));
            if let Some(tab) = tab {
                space.tabs.push(tab);
            }
            space
        };
        let spaces = vec![
            space("B", Some(tab(1, "b", scratch.0.join("B")))),
            space("C", Some(tab(2, "c", scratch.0.join("C")))),
            space("A", None),
        ];
        let session = |id: &str, root: &std::path::Path| SessionInfo {
            cwd: Some(root.to_string_lossy().into_owned()),
            ..SessionInfo::named(id, id)
        };
        let mut working_b = session("b", &scratch.0.join("B"));
        working_b.activity = Some(Wire::Working);
        let mut working_c = session("c", &scratch.0.join("C"));
        working_c.activity = Some(Wire::Working);
        // No real start: what the tab follows is all that says its state.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let _server_end = serve_here(cx, &scratch.0, vec![working_b, working_c]);
        cx.update(|cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 2, 1000., 1.);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx)));
        draw(&mut cx);
        // Next reaches B, and the visit itself builds B's restored
        // tab — the server's tone keeps B in Working the same update.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 0);
            assert!(ws.spaces[0].tabs[0].is_built(), "the visit built B's tab");
        });
        // The next step, still before any snapshot: the visit made no
        // section change of its own, so the run keeps its captured
        // walk and reaches C — not the rebuild that lands back on A.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 1,
                "a visit's own section change never rebuilds the walk"
            )
        });
    }

    /// A failed canvas agent — the conversation floating over a canvas
    /// pane, not a session of the pane's own — puts its workspace under
    /// Needs you too: the failure lookup finds the pane's agent the same
    /// own-or-floating way [`Workspace::pane_agent`] does.
    #[cfg(all(test, unix))]
    #[gpui_kit::test]
    fn a_failed_canvas_agent_needs_you(cx: &mut TestAppContext) {
        use gpui_kit::{AppContext, Focusable, Modifiers, point, px};
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        use super::super::super::render::tests::drawn_workspace;
        use crate::features::canvas::CanvasView;
        use crate::features::remote;
        use crate::shared::pane::{PaneFactories, PaneItem};
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-canvas-{}-{:?}",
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
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        // A canvas pane factory like the app's own.
        cx.update(|_, cx| {
            let mut factories = PaneFactories::get(cx);
            factories.canvas = Some(Rc::new(|path, window, cx| {
                let view = cx.new(|cx| CanvasView::open(path, window, cx));
                let focus = view.focus_handle(cx);
                let title = view.clone();
                PaneItem {
                    kind: PaneKind::Canvas,
                    view: view.into(),
                    focus,
                    title: Rc::new(move |cx| title.read(cx).title()),
                    unsaved: None,
                }
            }));
            cx.set_global(factories);
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        // A canvas tab opens over a file of its own.
        let board = root.join("board.json");
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Canvas, board.clone(), None, None, window, cx)
            })
        });
        draw(&mut cx);
        // The canvas's agent button starts the floating conversation. It
        // has no debug selector, so the click lands where the canvas
        // always puts it: the centered tool bar's own place for the
        // button, read from the pane it floats over.
        let pane = cx
            .debug_bounds("workspace-sibling-pane")
            .expect("the canvas pane is drawn");
        let bar_half = 262.5;
        let agent_from_bar_left = 473.;
        let at = point(
            pane.center().x + px(agent_from_bar_left - bar_half),
            pane.bottom() - px(36.),
        );
        cx.simulate_click(at, Modifiers::none());
        draw(&mut cx);
        // The agent runs on this machine's server as "c1", which the
        // server lists as failed.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.focused_pane().expect("the canvas pane");
                let canvas = ws.canvas_view(pane).expect("a canvas pane");
                let agent = canvas
                    .read(cx)
                    .agent_session()
                    .expect("the floating agent started");
                agent.update(cx, |session, _| session.follow_served(Some("c1".into())));
            })
        });
        let mut failed = SessionInfo::named("c1", "c1");
        failed.cwd = Some(root.to_string_lossy().into_owned());
        failed.activity = Some(Wire::Error);
        failed.error = Some("the agent ended".into());
        // The drawn-window test's context differs, so it sets the socket
        // up itself, the same way the helper does: the binding below
        // keeps the other end alive, as the helper's caller does.
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_this_machine(
                pi_rpc::remote::Connection::plain(
                    pi_rpc::remote::Stream::Unix(ours),
                    "here".into(),
                )
                .unwrap(),
                vec![failed],
                cx,
            );
        });
        let _server_end = theirs;
        cx.update(|_, cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        let sections = workspace.read_with(&cx, |ws, cx| {
            let products = ws.fresh_workspace_products(cx);
            ws.drawn_group_sections(&products, cx)
                .into_iter()
                .map(|section| (section.status, section.spaces))
                .collect::<Vec<_>>()
        });
        assert_eq!(
            sections,
            vec![(GroupStatus::NeedsYou, vec![0])],
            "the failed canvas agent needs you"
        );
    }

    /// A canvas pane holds no session of its own, so its cached flags
    /// never carry what the agent floating over it does — but that
    /// agent still counts: a waiting one puts its workspace under
    /// Needs you, a quiet one leaves it Idle.
    #[gpui_kit::test]
    fn a_canvas_agents_waiting_counts_in_its_workspace(cx: &mut TestAppContext) {
        use gpui_kit::{AppContext, Focusable, Modifiers, point, px};
        use pi_rpc::{UiMethod, UiRequest};

        use super::super::super::render::tests::drawn_workspace;
        use crate::features::canvas::CanvasView;
        use crate::shared::pane::{PaneFactories, PaneItem};
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-status-groups-canvas-waiting-{}-{:?}",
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
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        // A canvas pane factory like the app's own.
        cx.update(|_, cx| {
            let mut factories = PaneFactories::get(cx);
            factories.canvas = Some(Rc::new(|path, window, cx| {
                let view = cx.new(|cx| CanvasView::open(path, window, cx));
                let focus = view.focus_handle(cx);
                let title = view.clone();
                PaneItem {
                    kind: PaneKind::Canvas,
                    view: view.into(),
                    focus,
                    title: Rc::new(move |cx| title.read(cx).title()),
                    unsaved: None,
                }
            }));
            cx.set_global(factories);
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        // A canvas tab opens over a file of its own.
        let board = root.join("board.json");
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Canvas, board.clone(), None, None, window, cx)
            })
        });
        draw(&mut cx);
        // The canvas's agent button starts the floating conversation. It
        // has no debug selector, so the click lands where the canvas
        // always puts it: the centered tool bar's own place for the
        // button, read from the pane it floats over.
        let pane = cx
            .debug_bounds("workspace-sibling-pane")
            .expect("the canvas pane is drawn");
        let bar_half = 262.5;
        let agent_from_bar_left = 473.;
        let at = point(
            pane.center().x + px(agent_from_bar_left - bar_half),
            pane.bottom() - px(36.),
        );
        cx.simulate_click(at, Modifiers::none());
        draw(&mut cx);
        let agent = cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.focused_pane().expect("the canvas pane");
                let canvas = ws.canvas_view(pane).expect("a canvas pane");
                canvas
                    .read(cx)
                    .agent_session()
                    .expect("the floating agent started")
            })
        });
        cx.update(|_, cx| cx.set_global(workspace_group::Choice(WorkspaceGroupBy::Status)));
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Idle, vec![0])],
            "a quiet floating agent leaves its workspace idle"
        );
        // The floating agent asks for a confirm: no pane flag carries
        // it, but its workspace goes under Needs you.
        agent.update_in(&mut cx, |session, window, cx| {
            session.receive_ui(
                UiRequest {
                    id: "ask".into(),
                    timeout: None,
                    method: UiMethod::Confirm {
                        title: "Continue?".into(),
                        message: String::new(),
                    },
                },
                window,
                cx,
            )
        });
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::NeedsYou, vec![0])],
            "a waiting floating agent needs you"
        );
    }
}
