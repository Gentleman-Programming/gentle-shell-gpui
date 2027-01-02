//! Move a stage's existing view between card and tree, never its page data.
use super::*;
use crate::features::browser::{BrowserPanel, external};

impl Workspace {
    pub(super) fn promote_browser(
        &mut self,
        panel: &Entity<BrowserPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if panel.read(cx).pane().is_some() {
            return;
        }
        let item = BrowserPanel::pane_item(panel, cx);
        let pane = self.register_built_pane(item, self.active_cwd(cx), None, cx);
        panel.update(cx, |panel, cx| panel.set_pane(Some(pane), cx));
        let target = self
            .tab()
            .and_then(|tab| tab.focused())
            .and_then(|focus| Some((focus, self.browser_room(focus, window)?)));
        if let Some((focused, axis)) = target {
            self.split_built_pane(focused, pane, axis, false, window, cx);
        } else {
            self.push_pane_tab(pane, window, cx);
        }
        self.tile_stages(window, cx);
    }

    /// The size the shown tab's panes fill, at the default interface size.
    fn browser_area(&self, window: &Window) -> (f32, f32) {
        let (mut width, height) = self.pane_area(window);
        let (measured, _) = self.browser_dock_room.get();
        if measured > 0. {
            width = measured;
        }
        let scale = f32::from(window.rem_size()) / 16.;
        (width / scale, height / scale)
    }

    /// How the shown tab's pane `target` splits to hold a page; `None`
    /// without room for both.
    fn browser_room(&self, target: PaneId, window: &Window) -> Option<SplitAxis> {
        let (width, height) = self.browser_area(window);
        let mut leaves = Vec::new();
        leaf_sizes(self.tab()?.built_tree()?, width, height, &mut leaves);
        let (_, w, h) = leaves.into_iter().find(|(id, ..)| *id == target)?;
        tile_axis(w, h)
    }

    /// Add `panel` as a pane beside `origin`, leaving the keyboard where it
    /// is. Side by side the page takes two thirds, as long as `origin` keeps
    /// its smallest useful width. It waits in the tray instead when `origin`
    /// is out of sight or has no room, or the window can't show pages.
    pub(super) fn open_browser_beside(
        &mut self,
        panel: Entity<BrowserPanel>,
        origin: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.room_beside(origin, window, cx);
        self.add_stage(panel.clone(), Some(origin), axis.is_some(), window, cx);
        if let Some(axis) = axis {
            self.split_beside(&panel, origin, axis, window, cx);
        }
    }

    /// How `origin` splits for a page beside it; `None` when it is out of
    /// sight or has no room, or the window can't show pages.
    pub(super) fn room_beside(
        &self,
        origin: PaneId,
        window: &Window,
        cx: &App,
    ) -> Option<SplitAxis> {
        let in_sight = self.home.is_none()
            && self.pane_location(origin) == Some((self.current, self.spaces[self.current].active))
            && self.tab().is_some_and(|t| t.state.zoomed_pane().is_none())
            && !external::window_on_wayland(cx);
        in_sight
            .then(|| self.browser_room(origin, window))
            .flatten()
    }

    /// Put `panel`'s page in a pane on `axis` of `origin`.
    pub(super) fn split_beside(
        &mut self,
        panel: &Entity<BrowserPanel>,
        origin: PaneId,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = BrowserPanel::pane_item(panel, cx);
        let pane = self.register_built_pane(item, self.active_cwd(cx), None, cx);
        panel.update(cx, |panel, cx| panel.set_pane(Some(pane), cx));
        let (width, height) = self.browser_area(window);
        if let Some(tree) = self.tab_mut().and_then(|t| t.built_tree_mut()) {
            tree.insert(&origin, pane, axis, false);
            if axis == SplitAxis::Horizontal {
                let (left, third) = (PaneDirection::Left, 0.5 - 1. / 3.);
                tree.resize_toward(&pane, left, third, MIN_PANE_WIDTH, width, height);
            }
        }
        self.tile_stages(window, cx);
        self.schedule_save(cx);
    }

    /// Take the leaf out of its actual tab (not necessarily the shown one).
    /// Removing its last leaf removes the tab, not the workspace or the stage.
    pub(super) fn detach_browser(
        &mut self,
        panel: &Entity<BrowserPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = panel.read(cx).pane() else {
            return;
        };
        panel.update(cx, |p, cx| p.set_pane(None, cx));
        let Some((space, index)) = self.pane_location(pane) else {
            return;
        };
        let shown =
            self.home.is_none() && self.current == space && self.spaces[space].active == index;
        let emptied = !self.spaces[space].tabs[index].state.remove_pane(&pane);
        if emptied {
            self.spaces[space].tabs.remove(index);
            tab_panel::after_removal(&mut self.spaces[space], index);
            self.prune_tab_selection(cx);
        }
        self.panes.remove(&pane);
        if shown {
            if emptied && !self.spaces[space].tabs.is_empty() {
                self.activate(self.spaces[space].active, window, cx);
            } else {
                self.focus_active(window, cx);
            }
        }
        self.schedule_save(cx);
        cx.notify();
    }
}
