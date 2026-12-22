//! Review answers before sending: whether a questionnaire's last answer waits
//! for a summary card. The choice lives in `session::questionnaire_review`.

use gpui_kit::assets::IconName;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{section, setting, switch};
use crate::features::session::questionnaire_review;
use crate::shared::language;

impl SettingsView {
    pub(super) fn questionnaire_review_section(&self, cx: &mut Context<Self>) -> Div {
        let review = language::text(cx, "settings.appearance.questionnaire_review.review");
        section(
            IconName::ListTodo,
            language::text(cx, "settings.appearance.questionnaire_review.section"),
        )
        .child(setting(
            review.clone(),
            Some(language::text(cx, "settings.appearance.questionnaire_review.review_hint").into()),
            div()
                .debug_selector(|| "questionnaire-review-switch".into())
                .child(
                    switch(
                        "questionnaire-review",
                        questionnaire_review::enabled(cx),
                        cx.listener(|_, on: &bool, _, cx| {
                            questionnaire_review::set_enabled(*on, cx);
                            cx.notify();
                        }),
                    )
                    .accessibility_label(review),
                ),
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use crate::features::session::questionnaire_review;
    use crate::features::workspace::{isolate_test_homes, settings_capture_window};
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};

    use super::super::SettingsView;
    use super::super::navigation::SettingsPage;

    fn draw(cx: &mut VisualTestContext) {
        // The first frame measures the page; the second draws for it.
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
    }

    /// Scroll the settings body so the control `selector` is in view.
    fn scroll_to(
        settings: &Entity<SettingsView>,
        selector: &'static str,
        cx: &mut VisualTestContext,
    ) {
        let body = cx.debug_bounds("settings-body").expect("settings body");
        let control = cx.debug_bounds(selector).expect(selector);
        settings.read_with(cx, |s, _| {
            let offset = s.body_scroll.offset().y;
            s.body_scroll
                .set_offset(point(px(0.), offset + body.top() - control.top() + px(40.)))
        });
        draw(cx);
    }

    #[gpui::test]
    fn the_review_switch_reflects_and_changes_the_preference(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::settings::questionnaire_review::tests::the_review_switch_reflects_and_changes_the_preference",
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|_, cx| questionnaire_review::set_enabled(false, cx));
        cx.simulate_resize(size(px(1280.), px(900.)));
        cx.update(|_, cx| {
            settings.update(cx, |this, cx| {
                this.page = SettingsPage::AppearanceWorkspace;
                cx.notify();
            })
        });
        draw(&mut cx);
        scroll_to(&settings, "questionnaire-review-switch", &mut cx);
        let toggle = |cx: &mut VisualTestContext| {
            let at = cx
                .debug_bounds("questionnaire-review-switch")
                .expect("review switch")
                .center();
            cx.simulate_click(at, Modifiers::none());
            draw(cx);
        };

        // Off at first: the switch draws off and a click turns it on.
        toggle(&mut cx);
        cx.update(|_, cx| assert!(questionnaire_review::enabled(cx)));
        // On now: the switch reflects it and a click turns it back off.
        toggle(&mut cx);
        cx.update(|_, cx| assert!(!questionnaire_review::enabled(cx)));

        let path = crate::shared::themes::store_path().expect("settings path");
        let saved = crate::shared::themes::read_key(&path, "reviewQuestionnaires")
            .expect("reviewQuestionnaires saved");
        assert_eq!(saved.as_bool(), Some(false));

        // The switch is named for screen readers and takes a click.
        cx.simulate_accessibility_activation();
        draw(&mut cx);
        let tree: serde_json::Value = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .and_then(|json| serde_json::from_str(&json).ok())
            .expect("an accessibility tree");
        let label = cx.update(|_, cx| {
            crate::shared::language::text(cx, "settings.appearance.questionnaire_review.review")
        });
        let switch = tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .find(|node| node["aria"]["role"] == "Switch" && node["aria"]["label"] == label)
            .unwrap_or_else(|| panic!("no named review switch: {tree}"));
        assert!(
            switch["aria"]["on_action"]
                .as_array()
                .is_some_and(|actions| actions.iter().any(|action| action == "Click")),
            "the review switch takes a screen reader's click"
        );
    }
}
