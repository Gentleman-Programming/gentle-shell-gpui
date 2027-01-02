use super::*;
use std::sync::{Arc, LazyLock};

static ROSE: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("rose.svg").to_vec(),
    ))
});

impl Workspace {
    pub(super) fn dot_sidebar_entry(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let name = language::text(cx, "workspace.sidebar.dot");
        let size = if compact { 24. } else { 32. };
        v_flex()
            .id("dot-sidebar-entry")
            .debug_selector(|| "dot-sidebar-entry".into())
            .role(Role::Button)
            .aria_label(name.clone())
            .flex_none()
            .w_full()
            .items_center()
            .py_1()
            .gap_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(compact && !self.popups_open(), |d| {
                let tip = name.clone();
                d.tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.run_palette_action(PaletteAction::GentleDot, window, cx);
            }))
            .child(img(ROSE.clone()).size(rems(size / 16.)))
            .when(!compact, |d| {
                d.child(
                    div()
                        .relative()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(1.))
                                .text_color(ui::accent().opacity(0.45))
                                .child(name.clone()),
                        )
                        .child(div().relative().child(name)),
                )
            })
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        Space, TabLayout, render::tests::drawn_workspaces, view::tests::isolated,
    };
    use gentle_core::workspaces::ProjectSection;
    use gpui_kit::{Modifiers, TestAppContext};

    #[gpui::test]
    fn projects_keep_indexes_and_drag_around_dot(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::sidebars::dot::tests::projects_keep_indexes_and_drag_around_dot",
        ) {
            return;
        }
        let data = crate::shared::data_dir::app().unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir_all(&root).unwrap();
        let root = dunce::canonicalize(root).unwrap();
        let spaces = vec![
            Space::new("gentle-dot".into(), data.join("other/dot-workspace")),
            Space::new("Renamed".into(), root.clone()),
            Space::new("Between".into(), data.join("between")),
            Space::new("Gentle Dot".into(), data.join("b")),
            Space::new("Last".into(), data.join("c")),
        ];
        let (workspace, mut main) = drawn_workspaces(cx, spaces, 1, 1200., 1.);
        workspace.update_in(&mut main, |ws, window, cx| {
            ws.assign_workspace_to_group(3, "Projects", cx);
            ws.assign_workspace_to_group(4, "Projects", cx);
            for group in [None, Some("Projects"), Some("Dot only")] {
                if let Some(name) = group {
                    ws.assign_workspace_to_group(1, name, cx);
                }
                assert_eq!(
                    ws.sidebar_project_sections(),
                    [
                        ProjectSection::Workspace(0),
                        ProjectSection::Workspace(2),
                        ProjectSection::Group {
                            name: "Projects",
                            members: vec![3, 4]
                        },
                    ]
                );
                assert_eq!(ws.workspace_sidebar_order(), [0, 2, 3, 4]);
            }
            ws.step_workspace(true, window, cx);
            assert_eq!(ws.current, 0);
            ws.switch_workspace(1, window, cx);
            ws.step_workspace(false, window, cx);
            assert_eq!(ws.current, 4);
            ws.go_to_workspace(3, window, cx);
            assert_eq!(ws.current, 3);
            ws.drop_workspace_on_row(3, 4, window, cx);
            let saved = ws.snapshot(cx);
            assert_eq!(saved.workspaces.len(), 5);
            assert_eq!(saved.workspaces[1].root, root);
            assert_eq!(saved.workspaces[saved.current].name, "Gentle Dot");
            assert_eq!(saved.workspaces[2].name, "Between");
            assert_eq!(saved.workspaces[3].name, "Last");
            assert_eq!(saved.current, 4);
            assert_eq!(ws.workspace_sidebar_order(), [0, 2, 3, 4]);
        });
    }

    #[gpui::test]
    fn chip_skips_dot_but_switches_to_its_namesake(cx: &mut TestAppContext) {
        use gpui_kit::MouseButton;

        if isolated(
            "features::workspace::sidebars::dot::tests::chip_skips_dot_but_switches_to_its_namesake",
        ) {
            return;
        }
        let data = crate::shared::data_dir::app().unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir_all(&root).unwrap();
        let spaces = vec![
            Space::new("Gentle Dot".into(), dunce::canonicalize(root).unwrap()),
            Space::new("Gentle Dot".into(), data.join("ordinary")),
        ];
        let (workspace, mut main) = drawn_workspaces(cx, spaces, 0, 1200., 1.);
        let chip = main.debug_bounds("workspace-chip").unwrap().center();
        main.simulate_mouse_down(chip, MouseButton::Right, Modifiers::none());
        main.simulate_mouse_up(chip, MouseButton::Right, Modifiers::none());
        main.run_until_parked();
        workspace.read_with(&main, |ws, _| assert!(ws.open_menu.is_none()));

        main.simulate_click(chip, Modifiers::none());
        main.run_until_parked();
        main.simulate_keystrokes("down enter");
        main.run_until_parked();
        workspace.read_with(&main, |ws, _| {
            assert_eq!(ws.current, 1);
            assert_eq!(ws.space().unwrap().root, data.join("ordinary"));
        });

        let chip = main.debug_bounds("workspace-chip").unwrap().center();
        main.simulate_mouse_down(chip, MouseButton::Right, Modifiers::none());
        main.simulate_mouse_up(chip, MouseButton::Right, Modifiers::none());
        main.run_until_parked();
        workspace.read_with(&main, |ws, _| assert!(ws.open_menu.is_some()));
    }

    #[gpui::test]
    fn the_last_project_stays_when_only_dot_is_left(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::sidebars::dot::tests::the_last_project_stays_when_only_dot_is_left",
        ) {
            return;
        }
        let data = crate::shared::data_dir::app().unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir_all(&root).unwrap();
        let spaces = vec![
            Space::new("Gentle Dot".into(), dunce::canonicalize(root).unwrap()),
            Space::new("A".into(), data.join("a")),
            Space::new("B".into(), data.join("b")),
        ];
        let (workspace, mut main) = drawn_workspaces(cx, spaces, 2, 1200., 1.);
        workspace.update_in(&mut main, |ws, window, cx| {
            let names = |ws: &super::Workspace| -> Vec<String> {
                ws.spaces.iter().map(|space| space.name.clone()).collect()
            };
            ws.spaces[0].last_active = u64::MAX;
            ws.delete_workspace(2, window, cx);
            assert_eq!(names(ws), ["Gentle Dot", "A"]);
            assert_eq!(ws.current, 1, "the next project shows, not Dot");
            ws.delete_workspace(1, window, cx);
            assert_eq!(names(ws), ["Gentle Dot", "A"]);
            ws.delete_workspace(0, window, cx);
            assert_eq!(names(ws), ["A"]);
        });
    }

    #[gpui::test]
    fn a_workspace_named_from_dot_goes_to_the_last_project(cx: &mut TestAppContext) {
        use crate::features::palette::PaletteAction;
        use gentle_core::workspace_commands::Command;

        if isolated(
            "features::workspace::sidebars::dot::tests::a_workspace_named_from_dot_goes_to_the_last_project",
        ) {
            return;
        }
        let data = crate::shared::data_dir::app().unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir_all(&root).unwrap();
        let root = dunce::canonicalize(root).unwrap();
        let spaces = vec![
            Space::new("Gentle Dot".into(), root.clone()),
            Space::new("A".into(), data.join("a")),
            Space::new("B".into(), data.join("b")),
        ];
        let (workspace, mut main) = drawn_workspaces(cx, spaces, 0, 1200., 1.);
        workspace.update_in(&mut main, |ws, window, cx| {
            ws.spaces[1].last_active = 2;
            ws.spaces[2].last_active = 1;
            let name = "notes".to_string();
            ws.run_palette_action(PaletteAction::CreateWorkspace { name }, window, cx);
            assert_eq!(ws.spaces[3].name, "notes");
            assert_eq!(ws.spaces[3].root, data.join("a"));
            assert_eq!(ws.workspace_sidebar_order(), [1, 2, 3]);
            // From a project it stays in that project's folder.
            ws.switch_workspace(2, window, cx);
            let name = "more".to_string();
            ws.run_palette_action(PaletteAction::CreateWorkspace { name }, window, cx);
            assert_eq!(ws.spaces[4].root, data.join("b"));
            // Dot's folder can't be asked for either.
            let name = "taken".to_string();
            let reserved = Command::Create { name, root };
            assert!(ws.workspace_command(reserved, window, cx).is_err());
            assert_eq!(ws.spaces.len(), 5);
        });
    }

    #[gpui::test]
    fn both_roses_reopen_one_editor(cx: &mut TestAppContext) {
        if isolated("features::workspace::sidebars::dot::tests::both_roses_reopen_one_editor") {
            return;
        }
        let data = crate::shared::data_dir::app().unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let spaces = vec![Space::new("Project".into(), data.clone())];
        let (workspace, mut main) = drawn_workspaces(cx, spaces, 0, 1200., 1.);
        let mut first = None;
        for compact in [false, true] {
            workspace.update_in(&mut main, |ws, window, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.set_sidebar_compact(compact, cx);
                ws.switch_workspace(0, window, cx);
            });
            main.run_until_parked();
            main.update(|window, cx| {
                let _ = window.draw(cx);
            });
            let rose = main.debug_bounds("dot-sidebar-entry").unwrap();
            assert!(rose.top() >= main.debug_bounds("command-center-entry").unwrap().bottom());
            if !compact {
                assert!(!data.join("dot-workspace").exists());
            }
            main.simulate_click(rose.center(), Modifiers::none());
            workspace.update_in(&mut main, |ws, window, cx| {
                let pane = ws.focused_pane().unwrap();
                let editor = ws.pane_agent(pane, cx).unwrap();
                let composer = editor.read(cx).composer();
                if compact {
                    assert_eq!(first, Some(editor));
                    assert_eq!(composer.read(cx).value().to_string(), "unsent");
                } else {
                    composer.update(cx, |state, cx| state.set_value("unsent", window, cx));
                    first = Some(editor);
                }
                assert_eq!(ws.workspace_sidebar_order(), [0]);
                assert_eq!(ws.spaces.len(), 2);
            });
        }
    }
}
