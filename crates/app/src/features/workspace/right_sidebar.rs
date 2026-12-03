//! Workspace tools share the existing sidebar slot and its resize/slide state.

use super::*;

pub(super) const ACTIVITY_BAR_WIDTH: f32 = 42.;

#[derive(Clone, Copy)]
struct ShortcutDrag(LayoutTool);

impl Workspace {
    pub(super) fn active_external_agent(&self) -> Option<Entity<crate::features::external_discovery::ExternalAgentView>> {
        self.external_space()?;
        let agent_at = |id| self.panes.get(&id)
            .and_then(|pane| pane.item.view.clone().downcast::<crate::features::external_discovery::ExternalAgentView>().ok());
        self.focused_pane().and_then(&agent_at)
            .or_else(|| self.tab()?.leaves().into_iter().find_map(&agent_at))
            .or_else(|| self.space()?.tabs.iter().flat_map(|tab| tab.leaves()).find_map(agent_at))
    }

    /// Only the selected and visible external Git panel polls its repository.
    pub(super) fn sync_external_changes_visibility(&self, cx: &mut Context<Self>) {
        let active = self.active_external_agent().filter(|_| self.sidebar_visible);
        for pane in self.panes.values() {
            let Ok(agent) = pane.item.view.clone().downcast::<crate::features::external_discovery::ExternalAgentView>() else { continue; };
            let visible = active.as_ref() == Some(&agent);
            if agent.read(cx).native_changes_visibility_needs_update(visible) {
                agent.update(cx, |agent, cx| agent.set_native_changes_visibility(visible, cx));
            }
        }
    }

    pub(super) fn reveal_external_project(&mut self, _tool: LayoutTool, cx: &mut Context<Self>) {
        if self.external_space().is_none() { return; }
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        if !self.sidebar_visible { self.toggle_sidebar(cx); }
        cx.emit(WorkspaceEvent::FilesVisibilityChanged(false));
        cx.notify();
    }

    pub(super) fn active_right_tool(&self, cx: &App) -> LayoutTool {
        if let Some(agent) = self.active_external_agent() { return agent.read(cx).project_section(); }
        if self.sidebar_history_active {
            LayoutTool::History
        } else if self.sidebar_memory_active {
            LayoutTool::Engram
        } else if self.sidebar_agents_active {
            LayoutTool::Agents
        } else if self
            .sidebar
            .as_ref()
            .is_some_and(|tree| tree.read(cx).is_git_tab())
        {
            LayoutTool::Git
        } else {
            self.sidebar
                .as_ref()
                .map_or(self.layout_profiles.current().dock, |_| LayoutTool::Files)
        }
    }

    /// Geometry only needs to know whether a panel exists, without reading
    /// its entity. External agent panes initialize their dock when created.
    pub(super) fn has_right_sidebar(&self) -> bool {
        if self.external_space().is_some() {
            self.active_external_agent().is_some()
        } else if self.sidebar_history_active {
            self.sidebar_history.is_some()
        } else if self.sidebar_memory_active {
            self.sidebar_memory.is_some()
        } else if self.sidebar_agents_active {
            self.sidebar_agents.is_some()
        } else {
            self.sidebar.is_some()
        }
    }

    pub(super) fn right_sidebar_view(&self, cx: &App) -> Option<AnyView> {
        if self.external_space().is_some() { return self.active_external_agent().and_then(|agent| agent.read(cx).project_dock()); }
        if self.sidebar_history_active {
            self.sidebar_history
                .as_ref()
                .map(|(_, view)| view.clone().into())
        } else if self.sidebar_memory_active {
            self.sidebar_memory
                .as_ref()
                .map(|(view, _)| view.clone().into())
        } else if self.sidebar_agents_active {
            self.sidebar_agents
                .as_ref()
                .map(|(view, _)| view.clone().into())
        } else {
            self.sidebar.clone().map(Into::into)
        }
    }

    pub(super) fn ensure_sidebar_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_memory.is_some() {
            return;
        }
        let root = self.root();
        let view = cx.new(|cx| MemoryView::new_docked(root, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, _: &MemoryEvent, _, cx| {
            if this.sidebar_memory_active && this.sidebar_visible {
                this.toggle_sidebar(cx);
            }
        });
        self.sidebar_memory = Some((view, subscription));
    }

    pub(super) fn ensure_sidebar_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_agents.is_some() {
            return;
        }
        let view = cx.new(|_| crate::features::agents_dock::AgentsDock::default());
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, _: &crate::features::agents_dock::Close, _, cx| {
                if this.sidebar_agents_active && this.sidebar_visible {
                    this.toggle_sidebar(cx);
                }
            },
        );
        self.sidebar_agents = Some((view, subscription));
    }

    /// Point the docked Agents panel at the shown tab's agent while it is on
    /// screen, and at none otherwise (its session then stops ticking and
    /// reading a helper's thread).
    pub(super) fn sync_agents_dock(&mut self, shown: bool, cx: &mut Context<Self>) {
        let Some((dock, _)) = self.sidebar_agents.as_ref() else {
            return;
        };
        let dock = dock.clone();
        let session = shown.then(|| self.tab_session(cx, |_| true)).flatten();
        dock.update(cx, |dock, cx| dock.follow(session, cx));
    }

    /// A helper picked in an agent's Helpers card (`pane` is that agent's
    /// pane): its activity shows in the docked Agents panel when that is on
    /// screen, which then follows that agent, else in the Agents window.
    pub(super) fn open_agent_activity(
        &mut self,
        pane: PaneId,
        session: &Entity<SessionView>,
        helper: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_visible
            && self.sidebar_agents_active
            && !self.files_sidebar_motion.suspended
            && let Some((dock, _)) = self.sidebar_agents.as_ref()
        {
            let dock = dock.clone();
            self.focus_pane(pane, window, cx);
            dock.update(cx, |dock, cx| dock.follow(Some(session.clone()), cx));
        }
        session.update(cx, |session, cx| session.show_agent_activity(helper, cx));
        cx.notify();
    }

    pub(super) fn ensure_sidebar_history(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let integrated = self.layout_profiles.active == LayoutPreset::Expanded;
        if let Some((path, view)) = &self.sidebar_history
            && *path == cwd
        {
            view.update(cx, |view, cx| view.set_integrated_git(integrated, cx));
            return;
        }
        let view = cx.new(|cx| {
            let mut view =
                crate::features::history::HistoryView::new_docked(cwd.clone(), window, cx);
            view.set_integrated_git(integrated, cx);
            view
        });
        cx.subscribe_in(
            &view,
            window,
            |this, _, event: &crate::features::history::OpenFullHistory, window, cx| {
                let Some(id) =
                    this.new_factory_pane(PaneKind::History, event.0.clone(), window, cx)
                else {
                    return;
                };
                if let Some(view) = this.panes.get(&id).and_then(|pane| {
                    pane.item
                        .view
                        .clone()
                        .downcast::<crate::features::history::HistoryView>()
                        .ok()
                }) {
                    view.update(cx, |view, cx| view.show(event.1.clone(), cx));
                }
                this.push_pane_tab(id, window, cx);
                if this.sidebar_visible && this.sidebar_history_active {
                    this.toggle_sidebar(cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &view,
            window,
            |this, _, section: &crate::features::history::GitSection, window, cx| {
                if this.layout_profiles.active == LayoutPreset::Expanded {
                    this.return_to_git_section(*section, window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &view,
            window,
            |this, _, _: &crate::features::history::ChooseGitFolder, window, cx| {
                this.choose_root(window, cx);
            },
        )
        .detach();
        self.sidebar_history = Some((cwd, view));
    }

    pub(super) fn show_sidebar_history(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.external_space().is_some() { self.select_right_tool(LayoutTool::History, window, cx); return; }
        self.ensure_sidebar_history(cwd, window, cx);
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        self.sidebar_history_active = true;
        self.sidebar_memory_active = false;
        self.sidebar_agents_active = false;
        self.layout_profiles.current_mut().dock = LayoutTool::History;
        self.schedule_save(cx);
        if self.sidebar_visible {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(false));
            cx.notify();
        } else {
            self.toggle_sidebar(cx);
        }
    }

    fn return_to_git_section(
        &mut self,
        section: crate::features::history::GitSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_history_active = false;
        self.sidebar_memory_active = false;
        self.sidebar_agents_active = false;
        self.layout_profiles.current_mut().dock = LayoutTool::Git;
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        if let Some(tree) = self.sidebar.clone() {
            tree.update(cx, |tree, cx| tree.show_git_section(section, window, cx));
        }
        if self.sidebar_visible {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(true));
        } else {
            self.toggle_sidebar(cx);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Show `tool` in the right dock without ever hiding it: unlike
    /// `select_right_tool`, a tool already shown stays shown. In Expanded,
    /// History is a section of Git, so Git counts as shown there.
    pub(super) fn reveal_right_tool(
        &mut self,
        tool: LayoutTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.sidebar_visible
            && match self.active_right_tool(cx) {
                LayoutTool::History => {
                    tool == LayoutTool::Git && self.layout_profiles.active == LayoutPreset::Expanded
                }
                active => active == tool,
            };
        if !shown {
            self.select_right_tool(tool, window, cx);
        }
    }

    pub(super) fn select_right_tool(
        &mut self,
        tool: LayoutTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.external_space().is_some() {
            if !matches!(tool, LayoutTool::Files | LayoutTool::Git | LayoutTool::History | LayoutTool::Engram | LayoutTool::Agents) {
                window.push_notification(Notification::info("This tool is not available in the external workspace."), cx);
                return;
            }
            if let Some(agent) = self.active_external_agent() {
                if self.sidebar_visible && agent.read(cx).project_section() == tool {
                    self.request_sidebar(cx);
                } else {
                    agent.update(cx, |agent, cx| agent.select_project_tool(tool, window, cx));
                    self.reveal_external_project(tool, cx);
                }
            }
            return;
        }
        // History is a section of Git in Expanded, including when the dock
        // is closed and reopened with the Git shortcut.
        if tool == LayoutTool::Git
            && self.layout_profiles.active == LayoutPreset::Expanded
            && self.sidebar_history_active
        {
            self.request_sidebar(cx);
            return;
        }
        if self.sidebar_visible && self.active_right_tool(cx) == tool {
            self.request_sidebar(cx);
            return;
        }
        self.files_sidebar_motion.requested_at = Some(std::time::Instant::now());
        if tool == LayoutTool::History {
            let cwd = self.root();
            self.show_sidebar_history(cwd, window, cx);
            return;
        }
        self.sidebar_history_active = false;
        self.sidebar_memory_active = tool == LayoutTool::Engram;
        self.sidebar_agents_active = tool == LayoutTool::Agents;
        self.layout_profiles.current_mut().dock = tool;
        self.schedule_save(cx);
        if self.sidebar_memory_active {
            self.ensure_sidebar_memory(window, cx);
        } else if self.sidebar_agents_active {
            self.ensure_sidebar_agents(window, cx);
        } else if let Some(tree) = self.sidebar.clone() {
            tree.update(cx, |tree, cx| {
                tree.select_sidebar_tool(tool == LayoutTool::Git, window, cx);
            });
        }
        if self.sidebar_visible {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(
                self.files_sidebar_visible(),
            ));
            cx.notify();
        } else {
            self.toggle_sidebar(cx);
        }
    }

    /// Tower has its own tab, unlike the docked tools and overlay screens.
    fn shown_tower(&self) -> Option<PaneId> {
        self.tab()?.leaves().into_iter().find(|id| {
            self.panes
                .get(id)
                .is_some_and(|pane| pane.item.kind == PaneKind::Tower)
        })
    }

    /// Keep the owning session, but only display panels from the visible tab.
    pub(super) fn agents_overlay_session(&self, cx: &App) -> Option<Entity<SessionView>> {
        self.tab_session(cx, |session| session.read(cx).agents_panel_open())
    }

    /// The shown tab's agent that `keep` accepts: the focused pane's, else
    /// the first pane's (a canvas pane's is the agent floating over it).
    fn tab_session(
        &self,
        cx: &App,
        keep: impl Fn(&Entity<SessionView>) -> bool,
    ) -> Option<Entity<SessionView>> {
        let tab = self.tab()?;
        let session = |id: PaneId| {
            self.panes
                .get(&id)
                .and_then(|pane| pane.session.clone())
                .or_else(|| self.canvas_view(id)?.read(cx).visible_agent_session())
                .filter(&keep)
        };
        tab.focused()
            .and_then(&session)
            .or_else(|| tab.leaves().into_iter().find_map(session))
    }

    fn agents_window_open(&self, cx: &App) -> bool {
        self.agents_overlay_session(cx).is_some()
    }

    fn toggle_rail_command(
        &mut self,
        action: PaletteAction,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        }
        match action {
            PaletteAction::Devices => self.devices.update(cx, |panel, cx| panel.toggle(cx)),
            PaletteAction::Screen(Screen::Tower) if self.shown_tower().is_some() => {
                if let Some(id) = self.shown_tower() {
                    self.close_pane(id, window, cx);
                }
            }
            _ if !selected => self.run_palette_action(action, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn rail_has_open_panel(&self, cx: &App) -> bool {
        self.sidebar_visible
            || self.overlay.is_some()
            || self.devices.read(cx).visible()
            || self.agents_window_open(cx)
    }

    fn toggle_rail_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rail_has_open_panel(cx) {
            self.toggle_sidebar(cx);
            return;
        }
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        }
        if self.devices.read(cx).visible() {
            self.devices.update(cx, |panel, cx| panel.hide(cx));
        }
        if let Some(session) = self.agents_overlay_session(cx) {
            session.update(cx, |session, cx| session.close_agents_panel(cx));
        }
        if self.sidebar_visible {
            self.toggle_sidebar(cx);
        }
        cx.notify();
    }

    pub(super) fn navigation_visible(&self) -> bool {
        self.layout_profiles.current().navigation_visible()
    }

    /// Capture live resize/visibility changes in just the active preset.
    pub(crate) fn presentation_snapshot(&self, cx: &App) -> LayoutProfiles {
        let mut profiles = self.layout_profiles.clone();
        let p = profiles.current_mut();
        p.tab_layout = self.tab_layout;
        p.tabs_sidebar_hidden = self.tabs_sidebar_hidden;
        p.sidebar_visible = self.sidebar_visible;
        p.dock = self.active_right_tool(cx);
        p.tabs_width = self.tabs_sidebar_width;
        p.files_width = self.files_sidebar_width;
        profiles
    }

    pub(super) fn apply_presentation(
        &mut self,
        mut profiles: LayoutProfiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        profiles.normalize();
        let p = profiles.current().clone();
        let switched = profiles.active != self.layout_profiles.active;
        let old_nav = self.navigation_visible();
        let old_dock = self.active_right_tool(cx);
        self.cancel_workspace_rename_state(cx);
        self.layout_profiles = profiles;
        let integrated = self.layout_profiles.active == LayoutPreset::Expanded;
        if let Some(tree) = self.sidebar.clone() {
            tree.update(cx, |tree, cx| {
                tree.set_original_tabs(p.original_controls, cx);
                tree.set_integrated_history(integrated, cx);
            });
        }
        if let Some((_, view)) = &self.sidebar_history {
            view.update(cx, |view, cx| view.set_integrated_git(integrated, cx));
        }
        self.tab_layout = p.tab_layout;
        self.sidebar_compact = p.navigation_compact();
        self.tabs_sidebar_hidden = p.tabs_sidebar_hidden;
        self.tabs_sidebar_width = p.tabs_width;
        self.files_sidebar_width = p.files_width;
        if old_nav != self.navigation_visible() {
            // Switching placement is atomic: the other tab list is already
            // gone, so never animate the new one from zero width.
            self.tabs_sidebar_motion.retarget(old_nav, true);
        }
        if old_dock != p.dock && self.external_space().is_none() {
            self.sidebar_memory_active = p.dock == LayoutTool::Engram;
            self.sidebar_history_active = p.dock == LayoutTool::History;
            self.sidebar_agents_active = p.dock == LayoutTool::Agents;
            if self.sidebar_memory_active {
                self.ensure_sidebar_memory(window, cx);
            } else if self.sidebar_agents_active {
                self.ensure_sidebar_agents(window, cx);
            } else if self.sidebar_history_active {
                self.ensure_sidebar_history(self.root(), window, cx);
            } else if let Some(tree) = self.sidebar.clone() {
                tree.update(cx, |tree, cx| {
                    tree.select_sidebar_tool(p.dock == LayoutTool::Git, window, cx);
                });
            }
        }
        if switched && !p.sidebar_visible {
            // A focus layout hides auxiliary surfaces without closing any
            // agent session, device, or central work tab.
            if self.devices.read(cx).visible() {
                self.devices.update(cx, |panel, cx| panel.hide(cx));
            }
            if let Some(session) = self.agents_overlay_session(cx) {
                session.update(cx, |session, cx| session.close_agents_panel(cx));
            }
        }
        if self.sidebar_visible != p.sidebar_visible {
            self.toggle_sidebar(cx);
        } else {
            cx.emit(WorkspaceEvent::FilesVisibilityChanged(
                self.files_sidebar_visible(),
            ));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn shortcut_selected(&self, tool: LayoutTool, cx: &App) -> bool {
        if tool.docked() {
            let active = self.active_right_tool(cx);
            let integrated_history = self.layout_profiles.active == LayoutPreset::Expanded
                && tool == LayoutTool::Git
                && active == LayoutTool::History;
            return self.sidebar_visible
                && !self.files_sidebar_motion.suspended
                && (active == tool || integrated_history);
        }
        match tool {
            LayoutTool::Devices => {
                let devices = self.devices.read(cx);
                devices.visible() && !devices.responsive_suspended()
            }
            LayoutTool::Tower => self.shown_tower().is_some(),
            LayoutTool::Docs => matches!(self.overlay, Some((Overlay::Docs(_), _))),
            LayoutTool::Usage => matches!(self.overlay, Some((Overlay::Usage(_), _))),
            LayoutTool::Profiles => matches!(self.overlay, Some((Overlay::Profiles(_), _))),
            LayoutTool::Sessions => matches!(self.overlay, Some((Overlay::Sessions(_), _))),
            LayoutTool::Providers => matches!(self.overlay, Some((Overlay::Providers(_), _))),
            LayoutTool::Configuration => matches!(self.overlay, Some((Overlay::Settings(_), _))),
            _ => false,
        }
    }

    fn activate_shortcut(&mut self, tool: LayoutTool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.agents_overlay_session(cx) {
            session.update(cx, |session, cx| session.close_agents_panel(cx));
        }
        if tool.docked() {
            if self.overlay.is_some() {
                self.close_overlay(window, cx);
            }
            self.select_right_tool(tool, window, cx);
            return;
        }
        let selected = self.shortcut_selected(tool, cx);
        let action = match tool {
            LayoutTool::Docs => PaletteAction::Docs,
            LayoutTool::Devices => PaletteAction::Devices,
            LayoutTool::Usage => PaletteAction::Usage,
            LayoutTool::Tower => PaletteAction::Screen(Screen::Tower),
            LayoutTool::Profiles => PaletteAction::Profiles,
            LayoutTool::Sessions => PaletteAction::Sessions,
            LayoutTool::Providers => PaletteAction::Providers,
            LayoutTool::Configuration => PaletteAction::Settings,
            _ => return,
        };
        self.toggle_rail_command(action, selected, window, cx);
    }

    fn move_shortcut(
        &mut self,
        tool: LayoutTool,
        placement: ToolPlacement,
        before: Option<LayoutTool>,
        cx: &mut Context<Self>,
    ) {
        let p = self.layout_profiles.current_mut();
        p.place(tool, placement);
        if let Some(target) = before {
            p.move_before(tool, target);
        }
        // A context-menu edit while Configuration is open must not be
        // overwritten by the settings view's next edit.
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            let view = view.clone();
            let profiles = self.presentation_snapshot(cx);
            view.update(cx, |view, cx| view.sync_presentation(profiles, cx));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn shortcut_menu(
        &mut self,
        tool: LayoutTool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let current = self
            .layout_profiles
            .current()
            .shortcuts
            .iter()
            .find(|s| s.tool == tool)
            .map(|s| s.placement);
        self.open_owned_menu(
            "layout-tool-menu",
            position,
            move |mut menu, _, _| {
                for placement in ToolPlacement::ALL {
                    let weak = weak.clone();
                    let label = if current == Some(placement) {
                        format!("✓ {}", placement.label())
                    } else {
                        placement.label().to_string()
                    };
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.close_menu(window, cx);
                            this.move_shortcut(tool, placement, None, cx);
                        });
                    }));
                }
                menu
            },
            window,
            cx,
        );
    }

    fn shortcut_button(
        &self,
        tool: LayoutTool,
        placement: ToolPlacement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.shortcut_selected(tool, cx);
        let size = if placement == ToolPlacement::Title {
            28.
        } else {
            34.
        };
        h_flex()
            .id(("layout-shortcut", tool as usize))
            .size(rems(size / 16.))
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(ui::raised()).text_color(ui::fg()))
            .when(!selected, |d| {
                d.text_color(ui::muted())
                    .hover(|d| d.bg(ui::surface_hover()))
            })
            .tooltip(move |window, cx| Tooltip::new(tool.label()).build(window, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.shortcut_menu(tool, event.position, window, cx);
                }),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.activate_shortcut(tool, window, cx)),
            )
            .on_drag(ShortcutDrag(tool), |drag, _, _, cx| {
                cx.new(|_| DragChip(drag.0.label().into()))
            })
            .drag_over::<ShortcutDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ShortcutDrag, _, cx| {
                cx.stop_propagation();
                this.move_shortcut(drag.0, placement, Some(tool), cx);
            }))
            .child(Icon::new(tool.icon()))
            .into_any_element()
    }

    pub(super) fn render_title_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let placement = ToolPlacement::Title;
        h_flex()
            .id("layout-title-tools")
            .gap_1()
            .min_w(rems(20. / 16.))
            .drag_over::<ShortcutDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ShortcutDrag, _, cx| {
                this.move_shortcut(drag.0, placement, None, cx);
            }))
            .children(
                self.layout_profiles
                    .current()
                    .shortcuts
                    .iter()
                    .filter(|s| s.placement == placement)
                    .map(|s| self.shortcut_button(s.tool, placement, cx)),
            )
    }

    pub(super) fn render_activity_bar(
        &self,
        placement: ToolPlacement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel_open = self.rail_has_open_panel(cx);
        let id = if placement == ToolPlacement::Left {
            "layout-left-rail"
        } else {
            "layout-right-rail"
        };
        let mut rail = v_flex()
            .id(id)
            .w(rems(ACTIVITY_BAR_WIDTH / 16.))
            .h_full()
            .flex_none()
            .items_center()
            .gap_1()
            .py_2()
            .rounded_xl()
            .bg(ui::panel())
            .border_1()
            .border_color(crate::shared::panel_borders::edge(cx))
            .drag_over::<ShortcutDrag>(|style, _, _, _| style.bg(ui::petal().opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ShortcutDrag, _, cx| {
                this.move_shortcut(drag.0, placement, None, cx);
            }));
        if placement == ToolPlacement::Right {
            rail = rail.child(
                h_flex()
                    .id("right-sidebar-toggle")
                    .size(rems(34. / 16.))
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(ui::muted())
                    .hover(|d| d.bg(ui::surface_hover()))
                    .tooltip(move |window, cx| {
                        Tooltip::new(if panel_open {
                            "Hide panels"
                        } else {
                            "Show panel"
                        })
                        .build(window, cx)
                    })
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_rail_panels(window, cx)),
                    )
                    .child(Icon::new(if panel_open {
                        IconName::PanelRightClose
                    } else {
                        IconName::PanelRightOpen
                    })),
            );
        }
        let scroll_id = if placement == ToolPlacement::Left {
            "layout-left-scroll"
        } else {
            "layout-right-scroll"
        };
        let profile = self.layout_profiles.current();
        let footer = profile
            .rail_tools(placement, true)
            .map(|tool| self.shortcut_button(tool, placement, cx))
            .collect::<Vec<_>>();
        rail.child(
            v_flex()
                .id(scroll_id)
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .gap_1()
                .overflow_y_scroll()
                .children(
                    profile
                        .rail_tools(placement, false)
                        .map(|tool| self.shortcut_button(tool, placement, cx)),
                ),
        )
        .when(!footer.is_empty(), |rail| {
            rail.child(
                v_flex()
                    .flex_none()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(ui::border())
                    .children(footer),
            )
        })
    }
}
