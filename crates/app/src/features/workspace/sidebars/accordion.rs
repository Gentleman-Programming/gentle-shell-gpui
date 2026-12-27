//! Accordion: every workspace is a group that opens in place, several at
//! once, with its tabs on an indent guide; the shown tab carries the accent
//! marker. A tab of another workspace opens it. While searching, every
//! workspace with a match opens. After its tabs come this machine's
//! sessions no tab holds whose folder is in it, detached; those in no
//! workspace's folder list after the workspaces. While Group by is
//! Status, the groups become up to three sections (`status_groups`) —
//! the status sections replacing the project groups' layout, their
//! headers and folds left out — and Group by: None draws the project
//! groups (`sidebar_project_sections`).

use super::super::command_center::Entry;
use super::machines::Detached;
use super::parts::INDENT;
use gentle_core::remote_machines::Placement;

/// Tallest one workspace's tab list grows in the Accordion (at 100%)
/// while other workspaces are listed: about a dozen rows.
const GROUP_MAX_HEIGHT: f32 = 360.;
use super::*;
use crate::features::workspace::workspace_group;
use crate::shared::language;
use gentle_core::workspace_groups::WorkspaceGroupBy;
use gpui_kit::component::scroll::ScrollableElement as _;

impl Workspace {
    pub(in super::super) fn render_accordion_sidebar(
        &mut self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let searching = self.searching(cx);
        let grouped = workspace_group::choice(cx) == WorkspaceGroupBy::Status;
        let mut list = v_flex()
            .id("accordion-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2()
            .pb_2()
            .gap_px();
        list = self
            .tab_list_keys(list, cx)
            .child(self.workspace_section(cx));
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let detached = self.detached_sessions(cx);
        let mut matches = 0;
        if grouped {
            // Group by: Status replaces the project groups' layout: the
            // sections' rows are all the sidebar draws — no project
            // header, no project fold — with the workspace drag off
            // ([`WorkspaceGroupBy::workspaces_draggable`]).
            let (sections, grouped_matches) = self.status_groups(&detached, cx);
            matches += grouped_matches;
            for section in sections {
                list = list.child(section);
            }
        } else {
            let mut spaces = self.sidebar_spaces_in(&self.drawn_workspace_order(cx), &detached, cx);
            for space in &mut spaces {
                space.tabs = self.accordion_tab_count(space.index, cx);
            }
            let sections = self.sidebar_project_sections(cx);
            for section in &sections {
                let members = self.section_members(section, searching);
                let rows = members
                    .iter()
                    .filter_map(|&index| {
                        // `spaces` is drawn order ([`Self::sidebar_spaces_in`]),
                        // not indexed by workspace: find the drawn entry for
                        // `index`.
                        let space = spaces.iter().find(|entry| entry.index == index)?;
                        let tabs = self.accordion_tabs(index, cx);
                        let named = space.name.to_lowercase().contains(&query);
                        let sessions: Vec<&Detached> = detached
                            .iter()
                            .filter(|d| d.placement == Placement::Workspace(index))
                            .filter(|d| {
                                !searching || named || d.at.title.to_lowercase().contains(&query)
                            })
                            .collect();
                        (!searching || !tabs.is_empty() || !sessions.is_empty() || named)
                            .then_some((space, tabs, sessions))
                    })
                    .collect::<Vec<_>>();
                let in_group = if let ProjectSection::Group { name, members: all } = section {
                    if !searching || !rows.is_empty() {
                        list = list.child(self.project_group_row(
                            name,
                            all,
                            &spaces,
                            !members.is_empty(),
                            false,
                            cx,
                        ));
                    }
                    true
                } else {
                    false
                };
                let mut rows_container =
                    v_flex().gap_px().when(in_group, |d| d.pl(rems(10. / 16.)));
                for (space, tabs, sessions) in rows {
                    matches += 1;
                    let open = searching || self.sidebar_space_listed(space.index);
                    rows_container = rows_container.child(self.space_row(
                        space,
                        Some(open),
                        "accordion-space",
                        workspace_group::choice(cx).workspaces_draggable(),
                        cx,
                    ));
                    if !open {
                        continue;
                    }
                    // The indent guide: a tree's, under the workspace's chevron.
                    // With other workspaces listed, a long one scrolls on its own
                    // so the headings after it stay in reach.
                    let bounded = !searching && self.spaces.len() > 1;
                    let mut guide = v_flex()
                        .id(("accordion-tabs", space.index))
                        .track_scroll(&self.tab_list.group_scroll(space.index))
                        .when(bounded, |guide| {
                            guide
                                .max_h(rems(GROUP_MAX_HEIGHT / 16.))
                                .overflow_y_scroll()
                        })
                        .flex_none()
                        .ml(rems(10. / 16.))
                        .pl(rems(4. / 16.))
                        .border_l_1()
                        .border_color(ui::border().opacity(0.6))
                        .gap_px();
                    if tabs.is_empty() && sessions.is_empty() {
                        guide = guide.child(Self::quiet_row(
                            language::text(cx, "workspace.sidebar.no_sessions"),
                            INDENT - 14.,
                        ));
                    }
                    for tab in &tabs {
                        guide = guide.child(self.tab_row(tab, INDENT - 14., cx));
                        if tab.panes > 1 {
                            guide = guide.children(self.split_sidebar_rows(tab, cx));
                        }
                    }
                    for session in sessions {
                        guide = guide.child(self.detached_row(session, cx));
                    }
                    rows_container = rows_container.child(guide);
                }
                list = list.child(rows_container);
            }
        }
        let elsewhere = self.other_folders_group(&detached, cx);
        let machines = self.machines_section(cx);
        let bots = self.bots_sidebar(gentle_core::remote_machines::THIS_MACHINE, &query, cx);
        if searching && matches == 0 && elsewhere.is_none() && machines.is_none() && bots.is_none()
        {
            list = list.child(Self::quiet_row(
                language::text(cx, "workspace.sidebar.no_match"),
                0.,
            ));
        }
        // No Machines section drew, so no machine row's + did either:
        // any open launcher is stale — its trigger stopped rendering
        // without a close to announce — so the set is retained against
        // nothing this frame, releasing the freeze it holds
        // ([`Self::machine_launchers_prune`]). The canvas watches from
        // the non-scrolling wrapper: a child of the scrolling list
        // counts into its content even absolute, scrolling it by its
        // own padding the moment it draws. With nothing open it does
        // not draw at all: nothing to retain, no per-frame work.
        let no_machines = machines.is_none();
        list = list.children(elsewhere).children(bots).children(machines);
        v_flex()
            .size_full()
            .pt_2()
            .child(self.sidebar_search(cx))
            .child(self.command_center_entry(Entry::Row, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list)
                    .when(
                        no_machines && !self.machine_launchers_open.is_empty(),
                        |d| d.child(self.machine_launchers_prune(Vec::new(), cx)),
                    )
                    .vertical_scrollbar(&self.tab_list.scroll),
            )
            .child(self.new_tab_tiles(("sidebar-add-agent", "sidebar-add-terminal"), cx))
            .into_any_element()
    }

    /// The indent guide under a workspace's row: its tabs (with a split
    /// tab's panes under it) and this machine's detached sessions placed
    /// in it. While other groups are listed and the search isn't
    /// filtering, a long one scrolls on its own so the headings after it
    /// stay in reach.
    pub(super) fn accordion_guide(
        &self,
        index: usize,
        tabs: &[TabEntry],
        sessions: &[&Detached],
        searching: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let bounded = !searching && self.spaces.len() > 1;
        let mut guide = v_flex()
            .id(("accordion-tabs", index))
            .track_scroll(&self.tab_list.group_scroll(index))
            .when(bounded, |guide| {
                guide
                    .max_h(rems(GROUP_MAX_HEIGHT / 16.))
                    .overflow_y_scroll()
            })
            .flex_none()
            .ml(rems(10. / 16.))
            .pl(rems(4. / 16.))
            .border_l_1()
            .border_color(ui::border().opacity(0.6))
            .gap_px();
        if tabs.is_empty() && sessions.is_empty() {
            guide = guide.child(Self::quiet_row(
                language::text(cx, "workspace.sidebar.no_sessions"),
                INDENT - 14.,
            ));
        }
        for tab in tabs {
            guide = guide.child(self.tab_row(tab, INDENT - 14., cx));
            if tab.panes > 1 {
                guide = guide.children(self.split_sidebar_rows(tab, cx));
            }
        }
        for session in sessions {
            guide = guide.child(self.detached_row(session, cx));
        }
        guide
    }

    /// How many tabs workspace `index` lists here, counted once: those
    /// following another machine's session and relay terminals list under
    /// Machines instead.
    pub(super) fn accordion_tab_count(&self, index: usize, cx: &App) -> usize {
        self.spaces[index]
            .tabs
            .iter()
            .filter(|tab| {
                self.tab_machine(&tab.state, cx).is_none()
                    && !self.tab_lists_under_machine(&tab.state, cx)
            })
            .count()
    }
}
