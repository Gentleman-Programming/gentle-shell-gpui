//! CPU and memory usage for Configuration → Appearance: whether the title bar
//! shows what Gentle Shell takes, and each figure by itself. What it shows
//! and measures is `features/resource_meter`.

use gentle_core::resource_meter::{Figure, Setting};
use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{control, section, setting, switch};
use crate::features::resource_meter;
use crate::shared::language;

const SHOW: &str = "resource-meter-show";

impl SettingsView {
    pub(super) fn resource_meter_section(&self, cx: &mut Context<Self>) -> Div {
        let chosen = resource_meter::setting(cx);
        let toggle = |id: &'static str, on: bool, change: fn(Setting, bool) -> Setting| {
            let works = id == SHOW || chosen.show;
            div().debug_selector(move || id.into()).child(
                switch(
                    id,
                    on,
                    cx.listener(move |_, on: &bool, _, cx| {
                        resource_meter::set(change(resource_meter::setting(cx), *on), cx);
                        cx.notify();
                    }),
                )
                .disabled(!works),
            )
        };
        section(
            IconName::Cpu,
            language::text(cx, "settings.appearance.meter.section"),
        )
        .child(setting(
            language::text(cx, "settings.appearance.meter.show"),
            Some(language::text(cx, "settings.appearance.meter.show_hint").into()),
            toggle(SHOW, chosen.show, Setting::turned),
        ))
        .child(control(
            language::text(cx, "meter.cpu"),
            !chosen.show,
            toggle("resource-meter-show-cpu", chosen.cpu, |setting, on| {
                setting.with(Figure::Cpu, on)
            }),
        ))
        .child(control(
            language::text(cx, "meter.memory"),
            !chosen.show,
            toggle(
                "resource-meter-show-memory",
                chosen.memory,
                |setting, on| setting.with(Figure::Memory, on),
            ),
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, px, size};
    use serde_json::json;

    use super::super::navigation::SettingsPage;
    use crate::features::resource_meter::tests::{Told, app_alone, drawn, measuring, watch};
    use crate::features::workspace::{isolate_test_homes, settings_capture_window};
    use crate::shared::themes;
    use gentle_core::resource_meter::{Fit, KEY};

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
    }

    /// Configuration › Appearance turns it on and off, whole and each
    /// figure, saved and in the title bar at once.
    #[gpui_kit::test]
    fn configuration_turns_it_on_and_off(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::settings::resource_meter::tests::configuration_turns_it_on_and_off",
        ) {
            return;
        }
        let dir = crate::TestDir::new();
        let store = dir.0.join("settings.json");
        let told = Told::default();
        told.say(app_alone(9., 1 << 30));
        cx.update(|cx| watch(Some(store.clone()), &told, cx));
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1400.), px(1000.)));
        cx.update(|_, cx| {
            settings.update(cx, |this, cx| {
                this.page = SettingsPage::AppearanceWorkspace;
                cx.notify();
            })
        });
        draw(&mut cx);
        // The section is among the last of its page.
        settings.update(&mut cx, |this, cx| {
            let end = this.body_scroll.max_offset();
            this.body_scroll.set_offset(point(px(0.), -end.y));
            cx.notify();
        });
        draw(&mut cx);
        let saved = || themes::read_key(&store, KEY);
        let press = |selector: &'static str, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, Modifiers::none());
            draw(cx);
        };
        assert_eq!(saved(), None, "off for whoever updates");
        assert!(cx.debug_bounds("resource-meter").is_none());
        // Off, its figures can't be chosen.
        press("resource-meter-show-cpu", &mut cx);
        assert_eq!(saved(), None);

        press("resource-meter-show", &mut cx);
        let both = json!({"show": true, "cpu": true, "memory": true});
        assert_eq!(saved(), Some(both.clone()));
        assert!(cx.debug_bounds("resource-meter-cpu").is_some());
        assert!(cx.debug_bounds("resource-meter-memory").is_some());
        assert_eq!(cx.update(|_, cx| drawn(cx)), Fit::Full);

        press("resource-meter-show-cpu", &mut cx);
        assert_eq!(
            saved(),
            Some(json!({"show": true, "cpu": false, "memory": true}))
        );
        assert!(cx.debug_bounds("resource-meter-cpu").is_none());
        assert!(cx.debug_bounds("resource-meter-memory").is_some());

        // Without the last one there is no meter; on again, it has both.
        press("resource-meter-show-memory", &mut cx);
        assert_eq!(
            saved(),
            Some(json!({"show": false, "cpu": true, "memory": true}))
        );
        assert!(cx.debug_bounds("resource-meter").is_none());
        assert_eq!(cx.update(|_, cx| measuring(cx)), None);
        press("resource-meter-show", &mut cx);
        assert_eq!(saved(), Some(both));
        press("resource-meter-show", &mut cx);
        assert!(cx.debug_bounds("resource-meter").is_none());
        assert_eq!(cx.update(|_, cx| measuring(cx)), None);
    }
}
