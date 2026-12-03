//! The Agents cards in a real headless GPUI window, without startup probes,
//! backend processes, workspace construction or configuration writes.

use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Pixels, Render,
    ScrollHandle, Styled as _, Subscription, Task, TestAppContext, VisualTestContext, Window,
    component::v_flex, px, size,
};

use super::{
    SettingsPage, SettingsView, Snapshot, bug_report, fonts, keyboard, packages, runs_on, theme,
};
use crate::features::workspaces::{LayoutProfiles, TabLayout};
use gpui_kit::component::input::InputState;
use std::path::PathBuf;

struct AgentsHost {
    settings: Entity<SettingsView>,
}

impl Render for AgentsHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settings.update(cx, |settings, cx| {
            let snapshot = Snapshot::default();
            v_flex()
                .size_full()
                .gap_3()
                .child(settings.gentle_ai_section(&snapshot, cx))
                .child(settings.agent_ui_section(cx))
        })
    }
}

/// Only create UI state. Unlike SettingsView::new, this deliberately starts
/// no discovery tasks, reads or watches; render the production cards above.
fn settings(window: &mut Window, cx: &mut Context<SettingsView>) -> SettingsView {
    let input = cx.new(|cx| InputState::new(window, cx));
    SettingsView {
        cwd: PathBuf::new(),
        tab_layout: TabLayout::Horizontal,
        sidebar_compact: false,
        tabs_sidebar_hidden: false,
        files_sidebar: false,
        _workspace_sub: Subscription::new(|| {}),
        layout_profiles: LayoutProfiles::from_saved(&Default::default()),
        page: SettingsPage::default(),
        body_scroll: ScrollHandle::new(),
        settings_search: input.clone(),
        _settings_search: Subscription::new(|| {}),
        shortcut_search: input,
        _shortcut_search: Subscription::new(|| {}),
        changelog: Default::default(),
        bug_report: bug_report::BugReport::new(window, cx),
        compact_categories_open: false,
        snapshot: None,
        load: Default::default(),
        package: packages::PackageUiState::new(window, cx),
        _job: Task::ready(()),
        glass: theme::GlassSliders::new(cx),
        panel_border_color: theme::PanelBorderColor::new(window, cx),
        background: Default::default(),
        shell_update: Default::default(),
        _app_update: Subscription::new(|| {}),
        notifications: Default::default(),
        setup: cx.new(crate::features::onboarding::OnboardingView::embedded),
        _setup: Subscription::new(|| {}),
        maestro: Default::default(),
        music: Default::default(),
        tower: Default::default(),
        devices: Default::default(),
        browsers: Default::default(),
        engram: Default::default(),
        theme_share: theme::ThemeShare::new(window, cx),
        fonts: fonts::FontsUi::new(window, cx),
        keymap: keyboard::KeymapUi::new(window, cx),
        session: None,
        _session_sub: None,
        shell_updates: Default::default(),
        shell_config: Default::default(),
        shell_status: Default::default(),
        sign_ins: Default::default(),
        runs_on: runs_on::RunsOn::new(window, cx),
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<AgentsHost>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(crate::shared::themes::Themes {
            catalog: crate::shared::themes::load_catalog(Vec::new(), Vec::new()),
            active: 0,
            glass: crate::shared::themes::Glass::DEFAULT,
            interface_size: 100,
            fonts: Default::default(),
        });
        cx.set_reduce_motion(true);
    });
    cx.add_window_view(|window, cx| AgentsHost {
        settings: cx.new(|cx| settings(window, cx)),
    })
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn check_columns(cx: &mut VisualTestContext, width: f32, rem: f32) {
    let value = bounds(cx, "settings-value-Persona");
    for selector in [
        "settings-persona-controls",
        "settings-background-control",
        "settings-agent-ui-control",
    ] {
        let control = bounds(cx, selector);
        assert!(
            (control.left() - value.left()).abs() < px(1.),
            "{selector} starts at {:?}, value at {:?} (width={width}, rem={rem})",
            control.left(),
            value.left(),
        );
        assert!(control.size.width > px(0.), "{selector} has no width");
        assert!(
            control.right() <= px(width) - px(rem) + px(1.),
            "{selector} overflows its card at width={width}, rem={rem}: {control:?}",
        );
    }
}

#[gpui_kit::test]
fn agents_controls_share_the_value_column_at_every_interface_size(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    let settings = host.read_with(cx, |host, _| host.settings.clone());
    settings.update(cx, |settings, _| {
        settings.shell_config.seed_persona(true, false)
    });
    // Card widths seen in the compact category-picker and wide rail layouts,
    // and a smaller nested surface. Resize in both directions without rebuilds.
    for rem in [12.8, 16., 24.] {
        for width in [480., 640., 900., 640., 480.] {
            cx.simulate_resize(size(px(width), px(1600.)));
            cx.update(|window, _| window.set_rem_size(px(rem)));
            host.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            check_columns(cx, width, rem);
            assert_eq!(
                bounds(cx, "settings-persona-selector").left(),
                bounds(cx, "settings-value-Persona").left()
            );
        }
    }
}

#[gpui_kit::test]
fn persona_feedback_and_pending_states_keep_the_value_column(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    let settings = host.read_with(cx, |host, _| host.settings.clone());
    cx.simulate_resize(size(px(480.), px(1600.)));
    cx.update(|window, _| window.set_rem_size(px(24.)));
    for (writable, pending) in [(true, false), (true, true), (false, false)] {
        settings.update(cx, |settings, cx| {
            settings.shell_config.seed_persona(writable, pending);
            settings.shell_config.persona_note = Some("The configuration changed while this update was pending. Please choose the persona again to apply it to new sessions.".into());
            cx.notify();
        });
        host.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        check_columns(cx, 480., 24.);
        assert_eq!(
            cx.debug_bounds("settings-persona-selector").is_some(),
            writable && !pending
        );
        let note = bounds(cx, "settings-persona-note");
        assert_eq!(note.left(), bounds(cx, "settings-value-Persona").left());
        assert!(note.right() <= px(457.));
        assert!(
            note.size.height > px(24.),
            "long feedback wraps instead of overflowing"
        );
    }
    settings.update(cx, |settings, cx| {
        settings.shell_config.seed_persona(true, true);
        settings.shell_config.persona_note = None;
        cx.notify();
    });
    host.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(
        bounds(cx, "settings-persona-controls").size.height > px(0.),
        "pending spinner remains visible without a note"
    );
}

#[gpui_kit::test]
fn legacy_persona_picker_remains_reachable_in_the_value_column(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    use std::{cell::Cell, rc::Rc};

    let (host, cx) = open(cx);
    let settings = host.read_with(cx, |host, _| host.settings.clone());
    settings.update_in(cx, |settings, window, cx| {
        // SessionView only starts its backend when rendered; the host draws
        // settings cards, never the session.
        settings.session = Some(cx.new(|cx| {
            crate::features::session::SessionView::new(PathBuf::new(), None, window, cx, false)
        }));
        cx.notify();
    });
    let opened = Rc::new(Cell::new(false));
    let seen = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&settings, move |_, event, _| {
            if matches!(event, super::SettingsEvent::OpenPersonaPicker) {
                seen.set(true);
            }
        })
    });
    cx.simulate_resize(size(px(480.), px(1600.)));
    host.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    check_columns(cx, 480., 16.);
    assert!(cx.debug_bounds("settings-persona-selector").is_none());
    let picker = bounds(cx, "settings-persona-controls");
    assert!(picker.size.height > px(0.));
    cx.simulate_click(picker.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(opened.get(), "the legacy picker still emits its event");
}
