//! What the tab rows and the strip say is going on, and what rows above them
//! leave out.

use std::rc::Rc;

use gentle_core::tab_attention::TabStatus;
use gentle_core::work::Work;
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, TestAppContext,
    VisualTestContext, Window, div, px,
};

use super::super::view::tests::workspace_window;
use crate::shared::pane::SplitAxis;

use super::super::{Invisible, PaneFactories, PaneItem, PaneKind, TabLayout, Workspace};

const REST: Work = Work {
    turn: false,
    helpers: 0,
    jobs: 0,
    services: 0,
};
const TURN: Work = Work { turn: true, ..REST };
const HELPER: Work = Work { helpers: 1, ..REST };
const JOB: Work = Work { jobs: 1, ..REST };
const SERVICE: Work = Work {
    services: 1,
    ..REST
};
const BOTH: Work = Work {
    helpers: 1,
    jobs: 2,
    ..REST
};
const ALL: Work = Work {
    turn: true,
    helpers: 1,
    jobs: 1,
    services: 1,
};

/// A window with one tab, in workspace 0, presented as `layout`.
fn one_tab(
    layout: TabLayout,
    cx: &mut TestAppContext,
) -> (gpui_kit::Entity<Workspace>, VisualTestContext) {
    let (workspace, mut cx) = workspace_window(cx);
    cx.update(|window, cx| {
        cx.set_reduce_motion(true);
        crate::features::files::init(cx);
        cx.set_global(PaneFactories {
            terminal: Some(Rc::new(|_, _, cx| PaneItem {
                kind: PaneKind::Terminal,
                view: cx.new(|_| Invisible).into(),
                focus: cx.focus_handle(),
                title: Rc::new(|_| "Terminal".into()),
                unsaved: None,
            })),
            ..Default::default()
        });
        workspace.update(cx, |ws, cx| {
            let pane = ws
                .new_factory_pane(PaneKind::Terminal, std::env::temp_dir(), window, cx)
                .unwrap();
            ws.push_pane_tab(pane, window, cx);
            // The fixture's profile disagrees with its field until it switches.
            ws.set_tab_layout(TabLayout::Vertical, cx);
            ws.set_tab_layout(layout, cx);
        });
    });
    draw(&mut cx);
    (workspace, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
}

fn at_work(
    workspace: &gpui_kit::Entity<Workspace>,
    work: Work,
    needs_you: bool,
    cx: &mut VisualTestContext,
) {
    workspace.update(cx, |ws, cx| {
        let id = ws.focused_pane().unwrap();
        let pane = ws.panes.get_mut(&id).unwrap();
        pane.work = work;
        pane.needs_you = needs_you;
        cx.notify();
    });
    draw(cx);
}

/// The marks of the row `row`, as `[turn, helpers, jobs, services, needs-you]`.
fn drawn(row: &str, cx: &mut VisualTestContext) -> [bool; 5] {
    [
        "work-turn",
        "work-helpers",
        "work-jobs",
        "work-services",
        "needs-you",
    ]
    .map(|mark| cx.debug_bounds(selector(row, mark)).is_some())
}

fn selector(row: &str, mark: &str) -> &'static str {
    format!("{row}-{mark}").leak()
}

const NONE: [bool; 5] = [false; 5];
const TAB: &str = "sidebar-tab-0-0";
const STRIP: &str = "strip-tab-2";

#[gpui::test]
fn a_tab_row_marks_each_kind_and_needs_you_replaces_them(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    let cases = [
        (REST, false, NONE),
        (TURN, false, [true, false, false, false, false]),
        (HELPER, false, [false, true, false, false, false]),
        (JOB, false, [false, false, true, false, false]),
        (SERVICE, false, [false, false, false, true, false]),
        (
            Work { jobs: 1, ..SERVICE },
            false,
            [false, false, true, true, false],
        ),
        (BOTH, false, [false, true, true, false, false]),
        (ALL, true, [false, false, false, false, true]),
    ];
    for (work, needs_you, expected) in cases {
        at_work(&workspace, work, needs_you, &mut cx);
        assert_eq!(drawn(TAB, &mut cx), expected, "{work:?} {needs_you}");
    }
}

/// Workspaces and project groups keep their one dot and their old words; a
/// service alone leaves them at rest.
#[gpui::test]
fn workspace_and_group_rows_carry_no_marks(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    workspace.update(&mut cx, |ws, _| {
        ws.spaces[0].project_group = Some("G".into());
    });
    let space = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |ws, cx| {
            let space = &ws.sidebar_spaces(cx)[0];
            (space.dot(cx).is_some(), space.tooltip(cx).to_string())
        })
    };
    let working = (true, "A · 1 tab · Agents are working here".to_string());
    let cases = [
        (ALL, false, working.clone()),
        (HELPER, false, working.clone()),
        (JOB, false, working),
        (SERVICE, false, (false, "A · 1 tab".to_string())),
        (
            ALL,
            true,
            (true, "A · 1 tab · An agent here needs you".to_string()),
        ),
    ];
    for (work, needs_you, expected) in cases {
        at_work(&workspace, work, needs_you, &mut cx);
        assert_eq!(drawn("accordion-space-0", &mut cx), NONE, "{work:?}");
        assert_eq!(drawn("sidebar-project-G", &mut cx), NONE, "{work:?}");
        assert_eq!(space(&mut cx), expected, "{work:?} {needs_you}");
    }
}

#[gpui::test]
fn a_service_alone_leaves_the_tab_at_rest(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    at_work(&workspace, SERVICE, false, &mut cx);
    workspace.read_with(&cx, |ws, cx| {
        let tab = &ws.sidebar_tabs(0, cx)[0];
        assert!(!tab.work.any());
        assert_ne!(tab.tone(), crate::shared::ui::accent());
        let id = ws.focused_pane().unwrap();
        assert!(ws.busy_titles([id], cx).is_empty());
    });
}

/// The strip keeps its orbit for any work and marks the kinds beside the title.
#[gpui::test]
fn the_strip_tab_marks_helpers_jobs_and_services(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Horizontal, cx);
    at_work(&workspace, ALL, false, &mut cx);
    assert_eq!(drawn(STRIP, &mut cx), [false, true, true, true, false]);
    at_work(&workspace, SERVICE, false, &mut cx);
    assert_eq!(drawn(STRIP, &mut cx), [false, false, false, true, false]);
    at_work(&workspace, ALL, true, &mut cx);
    assert_eq!(drawn(STRIP, &mut cx), [false, false, false, false, true]);
}

/// A stopped or sleeping session still says so beside a service's mark.
#[gpui::test]
fn a_failed_or_asleep_mark_stays_beside_a_service(cx: &mut TestAppContext) {
    struct Row(super::TabEntry);
    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().children(self.0.status_dot(true))
        }
    }
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    at_work(&workspace, SERVICE, false, &mut cx);
    let entry = workspace.read_with(&cx, |ws, cx| ws.sidebar_tabs(0, cx)[0].clone());
    for (failed, asleep) in [(true, false), (false, true)] {
        let mut entry = entry.clone();
        entry.failed = failed;
        entry.asleep = asleep;
        let (_, cx) = cx.add_window_view(|_, _| Row(entry));
        draw(cx);
        assert!(
            cx.debug_bounds("sidebar-tab-0-0-rest").is_some(),
            "{failed}"
        );
        assert!(cx.debug_bounds("sidebar-tab-0-0-work-services").is_some());
    }
}

/// A run that ended unseen reads as done only once its helpers and jobs end.
#[gpui::test]
fn done_waits_for_helpers_and_jobs_and_shows_beside_a_service(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    workspace.update(&mut cx, |ws, _| {
        let id = ws.focused_pane().unwrap();
        ws.panes.get_mut(&id).unwrap().done_unseen = true;
    });
    let cases = [
        (HELPER, false, TabStatus::Running),
        (JOB, false, TabStatus::Running),
        (SERVICE, true, TabStatus::DoneUnseen),
        (REST, true, TabStatus::DoneUnseen),
    ];
    for (work, done, status) in cases {
        at_work(&workspace, work, false, &mut cx);
        assert_eq!(
            cx.debug_bounds("agent-status-done").is_some(),
            done,
            "{work:?}"
        );
        workspace.read_with(&cx, |ws, cx| {
            let tab = &ws.spaces[0].tabs[ws.spaces[0].active];
            assert_eq!(ws.strip_status(tab, cx), Some(status), "{work:?}");
        });
    }
}

#[gpui::test]
fn the_tab_tooltip_says_what_runs_in_words(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    let cases = [
        (REST, "Terminal"),
        (TURN, "Terminal · Working"),
        (BOTH, "Terminal · Working · 1 agent · 2 jobs"),
        (SERVICE, "Terminal · 1 service running"),
        (
            Work {
                services: 2,
                ..REST
            },
            "Terminal · 2 services running",
        ),
        (
            ALL,
            "Terminal · Working · 1 agent · 1 job · 1 service running",
        ),
    ];
    for (work, expected) in cases {
        at_work(&workspace, work, false, &mut cx);
        let tip = workspace.read_with(&cx, |ws, cx| {
            ws.sidebar_tabs(0, cx)[0].tooltip(cx).to_string()
        });
        assert_eq!(tip, expected, "{work:?}");
    }
}

#[gpui::test]
fn four_marks_stay_inside_a_narrow_row_at_a_large_interface_size(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(24.));
    workspace.update(&mut cx, |ws, cx| {
        ws.resize_tab_sidebar(gentle_core::workspaces::SIDEBAR_MIN_WIDTH, cx);
        // A long name must give way to the marks.
        let id = ws.focused_pane().unwrap();
        ws.panes.get_mut(&id).unwrap().title = "a long conversation title ".repeat(8).into();
    });
    at_work(&workspace, ALL, false, &mut cx);
    let row = cx.debug_bounds("sidebar-tab-0-0").expect("the tab row");
    let close = cx.debug_bounds("sidebar-close-tab-0-0").expect("its close");
    let mut left = row.left();
    for mark in ["work-turn", "work-helpers", "work-jobs", "work-services"] {
        let bounds = cx.debug_bounds(selector(TAB, mark)).expect("drawn");
        assert!(
            bounds.left() >= left && bounds.right() <= close.left(),
            "{mark}: {bounds:?} in {row:?}, close {close:?}"
        );
        left = bounds.right();
    }
    assert!(close.right() <= row.right(), "{close:?} in {row:?}");
}

/// The fullest row: grouped, pinned, split, with its progress ring. Marks that
/// don't fit are left out, never the close button or all of the name.
#[gpui::test]
fn a_full_row_keeps_its_close_button_and_some_of_its_name(cx: &mut TestAppContext) {
    let (workspace, mut cx) = one_tab(TabLayout::Vertical, cx);
    cx.update(|_, cx| crate::features::session::todo_style::set_test_tab_progress(true, cx));
    workspace.update_in(&mut cx, |ws, window, cx| {
        ws.resize_tab_sidebar(gentle_core::workspaces::SIDEBAR_MIN_WIDTH, cx);
        ws.spaces[0].project_group = Some("G".into());
        let focused = ws.focused_pane().unwrap();
        let pane = ws
            .new_factory_pane(PaneKind::Terminal, std::env::temp_dir(), window, cx)
            .unwrap();
        ws.split_built_pane(focused, pane, SplitAxis::Horizontal, false, window, cx);
        ws.spaces[0].tabs[0].pinned = true;
    });
    for size in [12.8, 16., 24.] {
        cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(size));
        at_work(&workspace, ALL, false, &mut cx);
        workspace.update(&mut cx, |ws, cx| {
            let id = ws.focused_pane().unwrap();
            ws.panes.get_mut(&id).unwrap().todo = Some(crate::features::session::TodoBrief {
                progress: Default::default(),
                lines: Default::default(),
            });
            cx.notify();
        });
        draw(&mut cx);
        let row = cx.debug_bounds(TAB).expect("the tab row");
        let title = cx.debug_bounds("sidebar-tab-title-0-0").expect("its name");
        let close = cx.debug_bounds("sidebar-close-tab-0-0").expect("its close");
        assert!(close.right() <= row.right(), "{size}: {close:?} in {row:?}");
        assert!(
            title.size.width >= px(size * 1.5 - 0.5),
            "{size}: {title:?}"
        );
        assert!(drawn(TAB, &mut cx)[0], "{size}: the turn mark stays");
    }
}
