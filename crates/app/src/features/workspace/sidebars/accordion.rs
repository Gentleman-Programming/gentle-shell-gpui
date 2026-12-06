//! Accordion: every workspace is a group that opens in place, several at
//! once, with its tabs on an indent guide; the shown tab carries the accent
//! marker. A tab of another workspace opens it. While searching, every
//! workspace with a match opens.

use super::parts::INDENT;

/// Tallest one workspace's tab list grows in the Accordion (at 100%)
/// while other workspaces are listed: about a dozen rows.
const GROUP_MAX_HEIGHT: f32 = 360.;
use super::*;
use crate::shared::language;
use gpui_kit::component::scroll::ScrollableElement as _;

impl Workspace {
    pub(in super::super) fn render_accordion_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let searching = self.searching(cx);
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
        let mut matches = 0;
        for space in self.sidebar_spaces() {
            let tabs = self.visible_tabs(space.index, cx);
            if searching && tabs.is_empty() && !space.name.to_lowercase().contains(&query) {
                continue;
            }
            matches += 1;
            let open = searching || self.sidebar_space_listed(space.index);
            list = list.child(self.space_row(&space, Some(open), "accordion-space", cx));
            if !open {
                continue;
            }
            // The indent guide: a tree's, under the workspace's chevron.
            // With other workspaces listed, a long one scrolls on its own so
            // the headings after it stay in reach.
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
            if tabs.is_empty() {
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
            list = list.child(guide);
        }
        if searching && matches == 0 {
            list = list.child(Self::quiet_row(
                language::text(cx, "workspace.sidebar.no_match"),
                0.,
            ));
        }
        v_flex()
            .size_full()
            .pt_2()
            .child(self.sidebar_search(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list)
                    .vertical_scrollbar(&self.tab_list.scroll),
            )
            .child(self.new_tab_tiles(("sidebar-add-agent", "sidebar-add-terminal"), cx))
            .into_any_element()
    }
}
