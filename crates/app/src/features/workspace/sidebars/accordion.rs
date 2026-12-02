//! Accordion: every workspace is a group that opens in place, several at
//! once, with its tabs on an indent guide; the shown tab carries the accent
//! marker. A tab of another workspace opens it. While searching, every
//! workspace with a match opens.

use super::parts::INDENT;
use super::*;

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
            .gap_px()
            .child(self.workspace_section(cx));
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let mut matches = 0;
        for group in self.sidebar_machine_groups(cx) {
            let machine_matches = group.label.to_lowercase().contains(&query);
            let mut section = v_flex().gap_px().flex_none();
            let mut group_matches = 0;
            for space in group.spaces {
                let tabs = if searching && machine_matches {
                    self.sidebar_tabs(space.index)
                } else {
                    self.visible_tabs(space.index, cx)
                };
                if searching && !machine_matches && tabs.is_empty() && !space.name.to_lowercase().contains(&query) {
                    continue;
                }
                group_matches += 1;
                let open = searching || self.sidebar_space_open(space.index);
                section = section.child(self.space_row(&space, Some(open), "accordion-space", cx));
                if !open { continue; }
                // The indent guide stays scoped to this workspace.
                let mut guide = v_flex()
                    .flex_none()
                    .ml(rems(10. / 16.))
                    .pl(rems(4. / 16.))
                    .border_l_1()
                    .border_color(ui::border().opacity(0.6))
                    .gap_px();
                if tabs.is_empty() {
                    guide = guide.child(Self::quiet_row("No sessions yet", INDENT - 14.));
                }
                for tab in &tabs {
                    guide = guide.child(self.tab_row(tab, INDENT - 14., cx));
                    if tab.panes > 1 {
                        guide = guide.children(self.split_sidebar_rows(tab, cx));
                    }
                }
                section = section.child(guide);
            }
            if group_matches == 0 { continue; }
            list = list.child(
                h_flex().flex_none().min_w_0().gap_1p5().px_2().pt_2().pb_1()
                    .when(matches > 0, |d| d.mt_2().border_t_1().border_color(ui::border().opacity(0.6)))
                    .child(Icon::new(if group.source == "local" { IconName::SquareTerminal } else { IconName::Globe }).xsmall().text_color(ui::muted()))
                    .child(div().flex_1().min_w_0().truncate().text_xs().font_weight(FontWeight::MEDIUM).text_color(ui::muted()).child(group.label))
            ).child(section);
            matches += group_matches;
        }
        if searching && matches == 0 {
            list = list.child(Self::quiet_row("No matching workspaces or sessions", 0.));
        }
        v_flex()
            .size_full()
            .pt_2()
            .child(self.sidebar_search(cx))
            .child(list)
            .child(self.global_activity_row())
            .child(self.new_tab_tiles(("sidebar-add-agent", "sidebar-add-terminal"), cx))
            .into_any_element()
    }
}
